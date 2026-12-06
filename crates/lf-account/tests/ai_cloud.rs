use httpmock::prelude::*;
use lf_account::ai_cloud::{self, JobStatus, Kind, PromptNeed, QuoteRequest, Submit, Upload};
use lf_account::entitlement::{self, Entitlement, Standing};
use lf_account::{AccountError, Client, Instance};
use serde_json::json;

fn client(server: &MockServer) -> Client {
    let url = url::Url::parse(&server.url("/api")).unwrap();
    Client::new(Instance::custom(url).unwrap(), "1.0.0")
        .with_token("t")
        .with_studio("frames")
}

fn job_body(status: &str, extra: serde_json::Value) -> serde_json::Value {
    let mut job = json!({
        "id": "8d6f8a7e-0c1b-4e43-9d55-0a2f4c7b9a10",
        "tool": "image_edit", "model": "flux-klein", "status": status,
        "held_paise": 400, "charged_paise": 0, "error": null,
        "result_url": null, "result_mime": null, "width": null, "height": null,
        "balance_paise": 9600
    });
    if let (Some(j), Some(e)) = (job.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            j.insert(k.clone(), v.clone());
        }
    }
    json!({ "data": job })
}

#[test]
fn tools_are_read_with_their_inputs_and_models() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(GET)
            .path("/api/ai/tools")
            .header("Authorization", "Bearer t")
            .header("X-Studio", "frames");
        then.status(200).json_body(json!({"data": {
            "configured": true,
            "tools": [
                {"tool": "image_edit", "label": "Prompt edit", "kind": "image",
                 "inputs": ["image", "mask?"], "prompt": "required", "composite": true,
                 "max_refs": null, "seconds": null, "available": true,
                 "models": [{"model": "flux-klein", "label": "FLUX.2 klein", "typical_paise": 400}]},
                {"tool": "video_motion", "label": "Motion clip", "kind": "video",
                 "inputs": ["image"], "prompt": "optional", "composite": false,
                 "seconds": [5, 10], "available": false, "models": []},
                {"tool": "something_new", "label": "New", "kind": "hologram",
                 "inputs": [], "prompt": "maybe", "available": true}
            ]
        }}));
    });
    let tools = ai_cloud::tools(&client(&server)).unwrap();
    m.assert();
    assert!(tools.configured);
    let edit = tools.get("image_edit").unwrap();
    assert_eq!(edit.kind, Kind::Image);
    assert_eq!(edit.prompt, PromptNeed::Required);
    assert!(edit.composite && edit.available);
    assert_eq!(edit.input("mask"), Some(false));
    assert_eq!(edit.models[0].typical_paise, 400);
    let motion = tools.get("video_motion").unwrap();
    assert!(!motion.available);
    assert_eq!(motion.seconds_choices(), vec![5, 10]);
    // A tool or field this version does not know is read, never an error.
    let new = tools.get("something_new").unwrap();
    assert_eq!(new.kind, Kind::Other);
    assert_eq!(new.prompt, PromptNeed::None);
}

#[test]
fn a_quote_sends_only_what_is_set_and_says_when_to_confirm() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST).path("/api/ai/quote").json_body(
            json!({"tool": "image_upscale", "width": 4000, "height": 3000,
                              "scale": 4, "count": 30}),
        );
        then.status(200).json_body(json!({"data": {
            "tool": "image_upscale", "model": "topaz", "each_paise": 800,
            "total_paise": 24000, "count": 30, "balance_paise": 50000, "confirm": true}}));
    });
    let q = ai_cloud::quote(
        &client(&server),
        &QuoteRequest {
            tool: "image_upscale".into(),
            width: Some(4000),
            height: Some(3000),
            scale: Some(4),
            count: Some(30),
            ..QuoteRequest::default()
        },
    )
    .unwrap();
    m.assert();
    assert_eq!(q.total_paise, 24000);
    assert_eq!(q.balance_after(), 26000);
    assert!(q.affordable() && q.confirm && q.needs_confirm());
    assert_eq!(ai_cloud::credits(q.total_paise), "240 credits");
}

#[test]
fn a_job_is_sent_as_multipart_with_its_key() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST)
            .path("/api/ai/jobs")
            .header("Authorization", "Bearer t")
            .header_includes("Content-Type", "multipart/form-data")
            .body_includes("name=\"tool\"")
            .body_includes("image_edit")
            .body_includes("name=\"prompt\"")
            .body_includes("make the sky golden hour")
            .body_includes("name=\"image\"; filename=\"photo.jpg\"")
            .body_includes("name=\"mask\"; filename=\"mask.png\"")
            .body_includes("Content-Type: image/png")
            .body_includes("name=\"refs[]\"; filename=\"ref-1.jpg\"")
            .body_includes("name=\"idempotency_key\"")
            .body_includes("lf-abc")
            .body_includes("IMAGEBYTES");
        then.status(202).json_body(job_body("pending", json!({})));
    });
    let job = ai_cloud::submit(
        &client(&server),
        &Submit {
            tool: "image_edit".into(),
            prompt: Some("make the sky golden hour".into()),
            image: Some(Upload::new(
                b"IMAGEBYTES".to_vec(),
                "photo.jpg",
                "image/jpeg",
            )),
            mask: Some(Upload::new(b"MASK".to_vec(), "mask.png", "image/png")),
            refs: vec![Upload::new(b"R".to_vec(), "ref-1.jpg", "image/jpeg")],
            idempotency_key: Some("lf-abc".into()),
            ..Submit::default()
        },
    )
    .unwrap();
    m.assert();
    assert_eq!(job.status, JobStatus::Pending);
    assert_eq!(job.held_paise, 400);
    assert_eq!(job.balance_paise, Some(9600));
}

#[test]
fn the_same_key_again_returns_the_first_job_without_a_second_charge() {
    let server = MockServer::start();
    // The server answers 200 (not 202) with the job it already has.
    let m = server.mock(|when, then| {
        when.method(POST)
            .path("/api/ai/jobs")
            .body_includes("lf-same");
        then.status(200).json_body(job_body(
            "done",
            json!({"charged_paise": 400, "held_paise": 0,
                   "result_url": "https://files.example/r.png", "result_mime": "image/png"}),
        ));
    });
    let send = Submit {
        tool: "image_edit".into(),
        image: Some(Upload::new(vec![1], "photo.jpg", "image/jpeg")),
        idempotency_key: Some("lf-same".into()),
        ..Submit::default()
    };
    let a = ai_cloud::submit(&client(&server), &send).unwrap();
    let b = ai_cloud::submit(&client(&server), &send).unwrap();
    m.assert_calls(2);
    assert_eq!(a.id, b.id);
    assert_eq!(b.charged_paise, 400);
    assert_eq!(b.status, JobStatus::Done);
}

#[test]
fn limits_are_checked_before_anything_is_sent() {
    let server = MockServer::start();
    let m = server.mock(|when, then| {
        when.method(POST).path("/api/ai/jobs");
        then.status(202).json_body(job_body("pending", json!({})));
    });
    let too_big = Submit {
        tool: "image_edit".into(),
        image: Some(Upload::new(
            vec![0; ai_cloud::MAX_IMAGE_BYTES + 1],
            "photo.jpg",
            "image/jpeg",
        )),
        ..Submit::default()
    };
    assert!(matches!(
        ai_cloud::submit(&client(&server), &too_big),
        Err(AccountError::Validation(_))
    ));
    let long_key = Submit {
        tool: "image_edit".into(),
        idempotency_key: Some("k".repeat(81)),
        ..Submit::default()
    };
    assert!(ai_cloud::submit(&client(&server), &long_key).is_err());
    m.assert_calls(0);
}

#[test]
fn a_job_is_polled_and_its_result_downloaded_without_the_token() {
    let server = MockServer::start();
    let url = server.url("/files/result.png?sig=1");
    let poll = server.mock(|when, then| {
        when.method(GET)
            .path("/api/ai/jobs/8d6f8a7e-0c1b-4e43-9d55-0a2f4c7b9a10");
        then.status(200).json_body(job_body(
            "done",
            json!({"charged_paise": 400, "held_paise": 0, "result_url": url,
                   "result_mime": "image/png", "width": 1024, "height": 768}),
        ));
    });
    let file = server.mock(|when, then| {
        when.method(GET)
            .path("/files/result.png")
            .query_param("sig", "1")
            .header_missing("Authorization");
        then.status(200).body("PNGDATA");
    });
    let c = client(&server);
    let job = ai_cloud::job(&c, "8d6f8a7e-0c1b-4e43-9d55-0a2f4c7b9a10").unwrap();
    poll.assert();
    assert_eq!(job.status, JobStatus::Done);
    assert_eq!((job.width, job.height), (Some(1024), Some(768)));
    let bytes = ai_cloud::download(&c, job.result_url.as_deref().unwrap()).unwrap();
    file.assert();
    assert_eq!(bytes, b"PNGDATA");
}

#[test]
fn an_expired_link_says_so() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/files/old.png");
        then.status(403).body("expired");
    });
    let c = client(&server);
    assert!(matches!(
        ai_cloud::download(&c, &server.url("/files/old.png")),
        Err(AccountError::ResultExpired)
    ));
}

#[test]
fn errors_are_typed_with_ready_messages() {
    let server = MockServer::start();
    let c = client(&server);
    let mut m = server.mock(|when, then| {
        when.method(POST).path("/api/ai/quote");
        then.status(402).json_body(json!({
            "code": "ai_credits", "message": "You need 4 more credits.",
            "needed_paise": 400, "balance_paise": 0}));
    });
    let q = QuoteRequest {
        tool: "image_edit".into(),
        ..QuoteRequest::default()
    };
    match ai_cloud::quote(&c, &q) {
        Err(
            e @ AccountError::AiCredits {
                needed_paise: 400,
                balance_paise: 0,
                ..
            },
        ) => assert_eq!(e.to_string(), "You need 4 more credits."),
        other => panic!("{other:?}"),
    }
    for (status, body, check) in [
        (
            429,
            json!({"code": "ai_daily_cap"}),
            (|e: &AccountError| matches!(e, AccountError::AiDailyCap(m) if m == ai_cloud::DAILY_CAP))
                as fn(&AccountError) -> bool,
        ),
        (
            503,
            json!({"code": "ai_tool_unavailable", "message": "Down."}),
            |e| matches!(e, AccountError::AiUnavailable { tool: true, message } if message == "Down."),
        ),
        (503, json!({"code": "ai_unavailable"}), |e| {
            matches!(e, AccountError::AiUnavailable { tool: false, .. })
        }),
        (
            403,
            json!({"code": "ai_disabled"}),
            |e| matches!(e, AccountError::AiDisabled(m) if m == ai_cloud::AI_DISABLED),
        ),
        (
            422,
            json!({"code": "ai_rejected", "message": "Not allowed."}),
            |e| matches!(e, AccountError::AiRejected(m) if m == "Not allowed."),
        ),
        (
            422,
            json!({"errors": {"prompt": ["The prompt is required."]}}),
            |e| matches!(e, AccountError::Validation(m) if m["prompt"] == "The prompt is required."),
        ),
        (502, json!({}), |e| {
            matches!(e, AccountError::Server(502, _)) && ai_cloud::retryable(e)
        }),
    ] {
        m.delete();
        m = server.mock(|when, then| {
            when.method(POST).path("/api/ai/quote");
            then.status(status).json_body(body.clone());
        });
        let e = ai_cloud::quote(&c, &q).unwrap_err();
        assert!(check(&e), "{status} {body}: {e:?}");
        assert!(!e.to_string().is_empty());
    }
}

#[test]
fn the_entitlement_carries_the_credit_balance() {
    let server = MockServer::start();
    server.mock(|when, then| {
        when.method(GET).path("/api/desktop/entitlement");
        then.status(200).json_body(json!({"data": {
            "enabled": true, "standing": "active",
            "ai": {"available": true, "remaining": 40, "balance_paise": 12550,
                   "free_paise": 2550, "paid_paise": 10000},
            "studio": {"id": 3, "name": "Frames"}
        }}));
    });
    let e = entitlement::check(&client(&server)).unwrap();
    assert_eq!(e.ai.balance_paise, Some(12550));
    assert_eq!(e.ai.free_paise, Some(2550));
    assert_eq!(e.ai.paid_paise, Some(10000));
    assert_eq!(e.ai.remaining, Some(40));
    // An older server without credits still reads, and a cache round-trips.
    let old: Entitlement = serde_json::from_value(json!({
        "enabled": true, "standing": "active", "ai": {"available": true},
        "studio": {"id": 3, "name": "Frames"}
    }))
    .unwrap();
    assert_eq!(old.ai.balance_paise, None);
    let ex = Entitlement::example(Standing::Active, true);
    let back: Entitlement = serde_json::from_value(serde_json::to_value(&ex).unwrap()).unwrap();
    assert_eq!(back.ai.balance_paise, ex.ai.balance_paise);
}

#[test]
fn cloud_ai_needs_an_active_standing_and_a_recent_check() {
    use lf_account::entitlement::Decision;
    use std::time::Duration;
    let active = Entitlement::example(Standing::Active, true);
    assert!(Decision::Allow(active.clone()).cloud_ai_allowed());
    assert_eq!(
        Decision::Allow(active.clone()).balance_paise(),
        Some(25_000)
    );
    assert!(Decision::AllowStale(active.clone(), Duration::from_secs(3600)).cloud_ai_allowed());
    // Older than four hours: local AI stays, cloud AI waits for a check.
    let stale = Decision::AllowStale(active.clone(), Duration::from_secs(5 * 3600));
    assert!(!stale.cloud_ai_allowed());
    assert!(stale.local_ai_allowed());
    let read_only = Entitlement::example(Standing::ReadOnly, true);
    assert!(!Decision::Allow(read_only).cloud_ai_allowed());
    let mut off = active;
    off.ai.available = false;
    assert!(!Decision::Allow(off).cloud_ai_allowed());
}
