FFmpeg in lensflow-ImageEditor
==============================

The program "ffmpeg" (ffmpeg.exe on Windows) installed beside lensflow-ImageEditor is FFmpeg
8.1.4 (https://ffmpeg.org), (c) the FFmpeg developers, licensed under the GNU Lesser General
Public License version 2.1 or later (LGPL-2.1-or-later; the licence's text is in
COPYING.LGPLv2.1 beside this file). It is the LGPL build: no GPL or non-free parts are
enabled. lensflow-ImageEditor runs it as a separate program for the highlight reels and the
video tools; it is not linked into lensflow-ImageEditor. You may replace it with another
build of FFmpeg of your choosing.

Where it comes from
- Windows and Linux: the LGPL build of BtbN's FFmpeg-Builds, release
  autobuild-2026-12-03-12-48 (https://github.com/BtbN/FFmpeg-Builds), whose scripts list
  the libraries built into it, each under its own (LGPL-compatible) licence.
- macOS: built from FFmpeg's own source by this project's .github/workflows/ffmpeg.yml with
  --disable-gpl --disable-nonfree, using Apple's VideoToolbox and AudioToolbox and no other
  outside libraries.

Source code (the LGPL's offer)
The complete source of this FFmpeg is available, free of charge, from:
- https://ffmpeg.org/releases/ffmpeg-8.1.4.tar.xz
  (SHA-256 8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac)
- LensFlow's copy of the same file, beside the builds we ship:
  https://github.com/sandeepnarware/lensflow-image-editor/releases/tag/ffmpeg-8.1.4
- the build scripts: https://github.com/BtbN/FFmpeg-Builds (Windows, Linux) and
  https://github.com/sandeepnarware/lensflow-image-editor/blob/main/.github/workflows/ffmpeg.yml
  (macOS).
For at least three years from the date you received this program, LensFlow will also send a
copy of that source on request, for no more than the cost of sending it: write to
sandeep.kumar.narware@gmail.com.
