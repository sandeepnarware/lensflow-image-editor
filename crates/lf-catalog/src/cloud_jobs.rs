//! Cloud AI jobs (schema v14): one row per photo of a cloud batch, written before anything is
//! sent, so a batch survives a quit or a crash. On the way back a job already sent (it has the
//! server's id) is polled, never sent again; one not yet sent is sent with the same
//! idempotency key, which the server answers with the first job if it did arrive, so nothing
//! is charged twice.
//!
//! A row goes `queued` → `submitted` (the server's id is known) → `done` (the server finished;
//! the result is not written yet) → `written` (the new file beside the photo), or `failed`.
//! "Retry failed" makes a failed row `queued` again with the next attempt's key (the server
//! keeps answering a failed job's key with that failed job).
//!
//! The catalogue never touches pixels: `params` is the request as JSON (the app's own
//! format), and `mask` is the PNG to send, kept only so a resumed job sends the same mask.

use crate::db::{Catalog, Result};
use crate::model::{now, ts};
use rusqlite::OptionalExtension;
use std::path::PathBuf;

/// Where a cloud job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudStatus {
    /// Not sent yet (or not known to have arrived).
    Queued,
    /// The server has it (pending or running there).
    Submitted,
    /// Finished on the server; its result is still to be written.
    Done,
    /// The result is written beside the photo.
    Written,
    Failed,
}

impl CloudStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CloudStatus::Queued => "queued",
            CloudStatus::Submitted => "submitted",
            CloudStatus::Done => "done",
            CloudStatus::Written => "written",
            CloudStatus::Failed => "failed",
        }
    }

    /// An unknown word (a newer version's) reads as queued: it is looked at again.
    pub fn parse(s: &str) -> CloudStatus {
        match s {
            "submitted" => CloudStatus::Submitted,
            "done" => CloudStatus::Done,
            "written" => CloudStatus::Written,
            "failed" => CloudStatus::Failed,
            _ => CloudStatus::Queued,
        }
    }

    /// Still to finish (queued, sent or waiting to be written).
    pub fn unfinished(self) -> bool {
        matches!(
            self,
            CloudStatus::Queued | CloudStatus::Submitted | CloudStatus::Done
        )
    }
}

/// A job to record.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewCloudJob {
    pub batch: String,
    pub photo_id: Option<i64>,
    pub tool: String,
    pub params: String,
    pub params_hash: String,
    pub idempotency_key: String,
    pub mask: Option<Vec<u8>>,
}

/// A recorded job.
#[derive(Debug, Clone, PartialEq)]
pub struct CloudJob {
    pub id: i64,
    pub batch: String,
    pub photo_id: Option<i64>,
    pub tool: String,
    pub params: String,
    pub params_hash: String,
    pub attempt: i64,
    pub idempotency_key: String,
    pub server_id: Option<String>,
    pub status: CloudStatus,
    pub held_paise: i64,
    pub charged_paise: i64,
    pub error: Option<String>,
    pub output_path: Option<PathBuf>,
    pub mask: Option<Vec<u8>>,
}

/// A batch's totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatchTotals {
    pub total: usize,
    pub written: usize,
    pub failed: usize,
    pub held_paise: i64,
    pub charged_paise: i64,
}

impl BatchTotals {
    pub fn unfinished(&self) -> usize {
        self.total - self.written - self.failed
    }
}

const COLUMNS: &str = "id, batch, photo_id, tool, params, params_hash, attempt, idempotency_key,
    server_id, status, held_paise, charged_paise, error, output_path, mask";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<CloudJob> {
    Ok(CloudJob {
        id: r.get(0)?,
        batch: r.get(1)?,
        photo_id: r.get(2)?,
        tool: r.get(3)?,
        params: r.get(4)?,
        params_hash: r.get(5)?,
        attempt: r.get(6)?,
        idempotency_key: r.get(7)?,
        server_id: r.get(8)?,
        status: CloudStatus::parse(&r.get::<_, String>(9)?),
        held_paise: r.get(10)?,
        charged_paise: r.get(11)?,
        error: r.get(12)?,
        output_path: r.get::<_, Option<String>>(13)?.map(PathBuf::from),
        mask: r.get(14)?,
    })
}

impl Catalog {
    /// Records `job` as queued and returns its id. A job with the same key that is still
    /// unfinished is not recorded twice: its id comes back instead.
    pub fn add_cloud_job(&self, job: &NewCloudJob) -> Result<i64> {
        let tx = self.write_tx()?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT id FROM cloud_jobs WHERE idempotency_key = ?1
                 AND status IN ('queued', 'submitted', 'done') ORDER BY id LIMIT 1",
                [&job.idempotency_key],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            tx.commit()?;
            return Ok(id);
        }
        let t = ts(now());
        tx.execute(
            "INSERT INTO cloud_jobs (batch, photo_id, tool, params, params_hash,
             idempotency_key, status, mask, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, ?8, ?8)",
            rusqlite::params![
                job.batch,
                job.photo_id,
                job.tool,
                job.params,
                job.params_hash,
                job.idempotency_key,
                job.mask,
                t
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(id)
    }

    pub fn cloud_job(&self, id: i64) -> Result<Option<CloudJob>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM cloud_jobs WHERE id = ?1"),
                [id],
                row,
            )
            .optional()?)
    }

    /// The batch's jobs, in the order they were recorded.
    pub fn cloud_jobs(&self, batch: &str) -> Result<Vec<CloudJob>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM cloud_jobs WHERE batch = ?1 ORDER BY id"
        ))?;
        let rows = st.query_map([batch], row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The batches with jobs still to finish, oldest first: what to resume after a restart.
    pub fn unfinished_cloud_batches(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT batch FROM cloud_jobs WHERE status IN ('queued', 'submitted', 'done')
             GROUP BY batch ORDER BY MIN(id)",
        )?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The batch's counts and credits.
    pub fn cloud_batch_totals(&self, batch: &str) -> Result<BatchTotals> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(status = 'written'), 0),
                    COALESCE(SUM(status = 'failed'), 0),
                    COALESCE(SUM(CASE WHEN status IN ('queued', 'submitted', 'done')
                                 THEN held_paise ELSE 0 END), 0),
                    COALESCE(SUM(charged_paise), 0)
             FROM cloud_jobs WHERE batch = ?1",
            [batch],
            |r| {
                Ok(BatchTotals {
                    total: r.get::<_, i64>(0)? as usize,
                    written: r.get::<_, i64>(1)? as usize,
                    failed: r.get::<_, i64>(2)? as usize,
                    held_paise: r.get(3)?,
                    charged_paise: r.get(4)?,
                })
            },
        )?)
    }

    fn update_cloud(&self, id: i64, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<()> {
        let tx = self.write_tx()?;
        let mut all: Vec<&dyn rusqlite::ToSql> = vec![&id];
        all.extend_from_slice(params);
        let t = ts(now());
        all.push(&t);
        let n = all.len();
        tx.execute(
            &format!("UPDATE cloud_jobs SET {sql}, updated_at = ?{n} WHERE id = ?1"),
            all.as_slice(),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The server took job `id` as `server_id`, holding `held` paise.
    pub fn set_cloud_submitted(&self, id: i64, server_id: &str, held: i64) -> Result<()> {
        self.update_cloud(
            id,
            "server_id = ?2, held_paise = ?3, status = 'submitted', error = NULL",
            &[&server_id, &held],
        )
    }

    /// What the server last said of a sent job (held and charged paise).
    pub fn set_cloud_credits(&self, id: i64, held: i64, charged: i64) -> Result<()> {
        self.update_cloud(
            id,
            "held_paise = ?2, charged_paise = ?3",
            &[&held, &charged],
        )
    }

    /// The server finished job `id`; its result is still to be written.
    pub fn set_cloud_done(&self, id: i64, charged: i64) -> Result<()> {
        self.update_cloud(
            id,
            "status = 'done', held_paise = 0, charged_paise = ?2",
            &[&charged],
        )
    }

    /// Job `id`'s result is written at `path`. Its mask is no longer needed.
    pub fn set_cloud_written(&self, id: i64, path: &std::path::Path) -> Result<()> {
        let path = path.to_string_lossy().into_owned();
        self.update_cloud(
            id,
            "status = 'written', output_path = ?2, held_paise = 0, mask = NULL, error = NULL",
            &[&path],
        )
    }

    /// Job `id` failed, saying `error` (the server releases what it held).
    pub fn set_cloud_failed(&self, id: i64, error: &str, charged: i64) -> Result<()> {
        self.update_cloud(
            id,
            "status = 'failed', error = ?2, held_paise = 0, charged_paise = ?3",
            &[&error, &charged],
        )
    }

    /// A failed job queued again as attempt `attempt + 1` with `key` (the next attempt's).
    pub fn retry_cloud_job(&self, id: i64, key: &str) -> Result<()> {
        self.update_cloud(
            id,
            "status = 'queued', attempt = attempt + 1, idempotency_key = ?2,
             server_id = NULL, error = NULL, held_paise = 0",
            &[&key],
        )
    }

    /// Forgets the batch (its files stay; stopping a batch the user gave up on).
    pub fn forget_cloud_batch(&self, batch: &str) -> Result<usize> {
        let tx = self.write_tx()?;
        let n = tx.execute("DELETE FROM cloud_jobs WHERE batch = ?1", [batch])?;
        tx.commit()?;
        Ok(n)
    }

    /// Forgets the batch's jobs not yet sent (Stop: what the server already has is kept, so
    /// it is still collected next time).
    pub fn drop_queued_cloud_jobs(&self, batch: &str) -> Result<usize> {
        let tx = self.write_tx()?;
        let n = tx.execute(
            "DELETE FROM cloud_jobs WHERE batch = ?1 AND status = 'queued'",
            [batch],
        )?;
        tx.commit()?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NewPhoto;

    fn catalogue() -> (tempfile::TempDir, Catalog, i64) {
        let dir = tempfile::tempdir().unwrap();
        let c = Catalog::open(dir.path()).unwrap();
        let f = c.add_folder("D:/shoot").unwrap();
        let id = c
            .add_photo(
                f,
                &NewPhoto {
                    path: "D:/shoot/a.nef".into(),
                    file_size: 1,
                    mtime: 1,
                    kind: "raw".into(),
                    orientation: 1,
                    ..Default::default()
                },
            )
            .unwrap();
        (dir, c, id)
    }

    fn job(photo: i64, key: &str) -> NewCloudJob {
        NewCloudJob {
            batch: "b1".into(),
            photo_id: Some(photo),
            tool: "image_edit".into(),
            params: "{\"prompt\":\"golden\"}".into(),
            params_hash: "h".into(),
            idempotency_key: key.into(),
            mask: Some(vec![1, 2, 3]),
        }
    }

    #[test]
    fn a_job_moves_from_queued_to_written_and_the_totals_follow() {
        let (_dir, c, photo) = catalogue();
        let id = c.add_cloud_job(&job(photo, "k1")).unwrap();
        // The same unfinished key is one job.
        assert_eq!(c.add_cloud_job(&job(photo, "k1")).unwrap(), id);
        let other = c.add_cloud_job(&job(photo, "k2")).unwrap();
        assert_ne!(other, id);
        assert_eq!(c.unfinished_cloud_batches().unwrap(), vec!["b1".to_owned()]);

        c.set_cloud_submitted(id, "srv-1", 400).unwrap();
        let t = c.cloud_batch_totals("b1").unwrap();
        assert_eq!((t.total, t.held_paise, t.charged_paise), (2, 400, 0));
        c.set_cloud_done(id, 400).unwrap();
        c.set_cloud_written(id, std::path::Path::new("D:/shoot/a_ai-image_edit.tif"))
            .unwrap();
        let j = c.cloud_job(id).unwrap().unwrap();
        assert_eq!(j.status, CloudStatus::Written);
        assert_eq!(j.server_id.as_deref(), Some("srv-1"));
        assert_eq!(j.mask, None, "the mask is dropped once written");
        assert_eq!(
            j.output_path.unwrap(),
            PathBuf::from("D:/shoot/a_ai-image_edit.tif")
        );

        c.set_cloud_failed(other, "The model refused it.", 0)
            .unwrap();
        let t = c.cloud_batch_totals("b1").unwrap();
        assert_eq!(
            (
                t.written,
                t.failed,
                t.unfinished(),
                t.held_paise,
                t.charged_paise
            ),
            (1, 1, 0, 0, 400)
        );
        assert!(c.unfinished_cloud_batches().unwrap().is_empty());

        // Retry: queued again with the next attempt's key.
        c.retry_cloud_job(other, "k2#2").unwrap();
        let j = c.cloud_job(other).unwrap().unwrap();
        assert_eq!(
            (j.status, j.attempt, j.idempotency_key.as_str()),
            (CloudStatus::Queued, 2, "k2#2")
        );
        assert_eq!(j.error, None);
        assert_eq!(c.drop_queued_cloud_jobs("b1").unwrap(), 1);
        assert_eq!(c.forget_cloud_batch("b1").unwrap(), 1);
        assert!(c.cloud_jobs("b1").unwrap().is_empty());
    }

    #[test]
    fn a_removed_photo_takes_its_jobs_with_it() {
        let (_dir, c, photo) = catalogue();
        c.add_cloud_job(&job(photo, "k")).unwrap();
        c.conn
            .execute("DELETE FROM photos WHERE id = ?1", [photo])
            .unwrap();
        assert!(c.cloud_jobs("b1").unwrap().is_empty());
    }

    #[test]
    fn an_unknown_status_reads_as_queued() {
        assert_eq!(CloudStatus::parse("hologram"), CloudStatus::Queued);
        for s in [
            CloudStatus::Queued,
            CloudStatus::Submitted,
            CloudStatus::Done,
            CloudStatus::Written,
            CloudStatus::Failed,
        ] {
            assert_eq!(CloudStatus::parse(s.as_str()), s);
        }
    }
}
