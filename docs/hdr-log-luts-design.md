# RapidRAW: V-Log HDR video export, log-to-log looks and a LUT browser. Design v2 (after review)

Base: upstream `CyberTimon/RapidRAW` main `dec4d15f` (2026-12-05). Everything below comes from reading this checkout and the GitHub issues/PRs; nothing was built or run in the app. Reviewed by Codex (gpt-6.2-sol) and an Opus 5.5 agent; both reviews were static code reads, and their findings are folded in (list at the end).

## Goal
Match what the Blender add-on Looklab does for Panasonic V-Log footage: HDR export (Rec.2100 PQ, 2000 nit target), film-look `.cube` LUTs that take V-Log in and give V-Log out, and a LUT browser with sorting, several categories per LUT, multi-select filter, favourites, bigger thumbnails. In RapidRAW's style, as small upstreamable PRs.

## Current state (verified in code)
- **V-Log decode already exists** for video (`video/camera_log.rs`: V-Log curve, V-Gamut to Rec.2020), picked by hand per media ("Camera Log"). Detection only knows Sony XML and DJI; a Panasonic file is not detected.
- **A real Lumix clip** (`P1164295.MOV`, probed with ffprobe): H.264 4:2:2 10-bit, 3840x2160, tagged `bt709/bt709/bt709` and `color_range=pc`. So today RapidRAW sees plain SDR: no HDR export, sRGB decode, BT.709 primaries.
- **HDR video export** exists (SDR / HLG / PQ, Rec.2020, 10-bit) but is hidden and forced to SDR unless some media is PQ/HLG-tagged (`src/store/videoExport.ts:541-542`, `VideoExportSection.tsx:175,602`; a second gate at `:241` for codecs; standalone export builds a fresh `MediaRef` without log, `:447-469`). The Rust side already picks HDR from the request (`export.rs:340-358`).
- **Peak** is fixed at 1000 nit for both HLG and PQ (`export.rs:350`). Still-export `hdr_headroom` is in stops. `MAX_STOPS = 4` (`render/hdr.rs:23`), so 2000 nit (3.30 stops) already fits; only a 4000 preset exceeds it, and that constant is shared with still export and the viewer. Preview uses the display's headroom (`playback.rs:513`), export uses the fixed 1000, so they soft-clip differently already.
- **Tone map** is the last step (`shader.wgsl:1580-1597`): AgX, or `hdr_soft_clip` (starts at 75% of the peak, per channel), or `sdr_rolloff`. PQ encode is fixed at 203/10000 (`video.wgsl:161-178`). x265 gets `hdr10=1` but no `master-display` / `max-cll`; other encoders go through hand-written libav bindings with no side-data API.
- **LUTs**: `.cube` / `.3dl` / HALD, 3D only, tetrahedral lookup, `Rgba16Float`, input clamped 0..1, `DOMAIN_*` ignored (open PR #2344). User LUTs are display-referred: applied after tone mapping on gamut-fitted sRGB capped at 1. The built-in Spektrafilm LUTs use a scene-referred branch (`shader.wgsl:2022`, flag `lutIsSceneReferred`) that feeds V-Log on **Rec.709** primaries and reads the output as display sRGB.
- **Camera LUT slot** (`MediaRef.lut`): sees the clip's code values but its output is clamped, sRGB-decoded and read as BT.709 with peak 1 (`video.wgsl:121`). It runs before WB, exposure and masks, has no intensity and no photo equivalent. `isCameraLut` is a filename regex (`useLutStore.ts:10-13`): a look LUT with "VLog" in its name would be treated as a camera LUT and locked out of the look slot in projects (`LUTControl.tsx:58`). A media can already hold both a log and a LUT (the LUT wins).

## What that means for our LUTs (analysis, not measured in the app)
Our LUTs are V-Log in, V-Log out. As a look LUT they get tone-mapped sRGB input and their output is read as sRGB: wrong tone, flat. As a camera LUT the output is decoded as sRGB/709 with no HDR: flat. So the default pipeline does not work with them on log or HDR footage, and a log-to-log mode is needed. A measurement plan is in "Parity fixture" below.

## Existing issues and PRs to build on
- Browser: PR #2234 (search, folders, favourites in `localStorage`, recents, lazy previews; open, conflicts with main, no update since 2026-11-21), issue #1394 (star LUTs; open), #1001 (cycle through LUTs; closed, the maintainer said he would do it), #1357. PR #1317 (preview panel and hover preview; merged).
- `.cube` domain: PR #2344 (open, touches the same shader/video/gpu code as the log-look work; our cubes are 0..1, so it is not blocking but merge order matters).
- HDR export: #34 (closed, done in 9be7729d), PRs #1288 and #2170 (closed; the maintainer's feedback: too big, no test framework, AI-style comments, split into focused PRs). #1864, #2318 open.
- Nothing exists upstream on log footage, V-Log, Panasonic detection, a PQ target in nits or LUT sorting/tags.
- PR rules: `.github/pull_request_template.md` (human tested, no needless AI comments, AI disclosure).

## Proposed PRs, in order (revised)
1. **HDR export for log sources, with a PQ peak.** One shared eligibility rule for both gates and standalone export (HDR allowed when a *used* clip has a Camera Log or an HDR tag; unused bin assets must not unlock it; SDR stays the default). `peak_nits` for PQ only (presets 1000 / 2000, custom up to the existing cap; HLG stays 1000). The same value drives playback preview: `min(display headroom, target)`. x265 `master-display` / `max-cll` as a separate small step; MaxCLL needs a measuring pass or is left out. No change to `MAX_STOPS`. A 4000 preset is out of scope.
2. **Range handling.** Decide the convention (see open decisions), then add an optional full/limited override on the media, applied once (proxies are re-encoded 10-bit limited ProRes, `proxy.rs:32,207`, so the override must not apply to them and the proxy cache key must include it).
3. **Log-to-log look LUT (explicit mode).** Not a new camera slot. Extend the scene-referred look branch into an enum: display (today) / log-in, display-out (today's built-ins) / **log-in, log-out (new)**. The new variant: working RGB, to V-Gamut/V-Log, LUT, inverse V-Log, back to working RGB, before tone mapping, with intensity mixed in linear. It uses the main shader, so it covers photos and video look grading, keeps intensity, and reuses the `lut_texture` binding. An explicit stored mode per LUT (never inferred from "both set"), so existing projects render the same. The LUT input convention is stated in the code (V-Log code values, 0..1 domain). Define output handling explicitly: values above 1 pass through the decode (V-Log 1.0 is about 46 scene-linear), values below 0 decode negative and are clamped consistently on CPU and GPU (they differ today). Fix the `isCameraLut` filename regex problem in the same PR or just before it.
4. **Panasonic V-Log detection** (suggest "V-Log" like Sony/DJI). Deferred until real files prove what the metadata looks like; it changes import defaults.
5. **LUT browser, on top of #2234** (needs agreement with that author first): (a) favourites stored per LUT library in app settings (`#[serde(default)]`, like `pinned_folders`) instead of `localStorage`; (b) sort by name; thumbnail size; prev/next stepping (#1001); (c) categories and multi-select filter (several per LUT, `categories.json` sidecar); (d) **similarity sort and automatic tags are the riskiest** (no upstream request): keep for last, as a separate PR, possibly not upstream.
6. Optional: HDR AVIF still export from the user's older local work (`hdr_avif.rs`, rav1e): only if wanted as an extra format on top of upstream's JXL/gain-map output.

## Parity fixture (before PR 3, and the answer to "does the pipeline work on HDR footage")
A small human-run check, with numbers in the PR text (the repo has no test framework, so none is added): the Lumix clip above; a 65^3 identity cube and one real look; known 10-bit codes (black 128, 18% grey 433); full and limited, and a mis-tagged file; GPU vs CPU frame path; paused seek vs playback; PQ export decoded back. Compare RapidRAW, Blender (Looklab) and an independent ffmpeg + OCIO path. Also check that thumbnails and look previews use the same log peak (`as_shot.rs:53` probes without the camera input).

## Open decisions for the user
1. **Range convention: settled by measurement.** Lumix V-Log files here are flagged `pc` and really are full range. Check: full-resolution luma histograms of three dark frames from different clips (`P1164634`, `P1102713`, `P1164494`, all H.264 4:2:2 10-bit, `pc`): the 0.1th percentile sits at code 128, 130 and 128, which is V-Log black (0.125 x 1023 = 127.9) read as full range, with a smooth noise spread through it. Read as limited range, black would be code 173.5 and 17% of one frame's pixels would lie below it. (An earlier area-averaged downscale test gave a false floor near 174; it was an averaging artefact.) A sample of 45 clips also contained one limited (`tv`) file with floor 65-67, which is a different, non-V-Log shooting mode. So RapidRAW honouring the flag is right for these files, and the Blender add-on's limited-range read of them is the error (the known +0.6 stop). Decision: keep the flag, give an override only for mis-tagged files, and fix the Blender side separately. Still unverified: a lens-cap black frame, and whether every Lumix mode sets the flag.
2. **Order/scope**: ship PRs 1 and 3 first (they make V-Log + looks + HDR export work end to end), browser after.
3. **GitHub**: you have no RapidRAW fork. PRs need one (`gh repo fork`), and any comment on #2234 / #1394 or any PR needs your explicit yes. Nothing has been posted.

## What the reviews changed (v1 to v2)
- Wrong path fixed (`src/store/videoExport.ts`); range detection also forces full for `yuvj*` and RGB.
- The camera-slot `LutThenLog` idea was dropped: it would double-apply the limited-range scale/bias, silently change existing projects that hold both log and LUT, runs before WB/exposure/masks, has no intensity and no photo path. Replaced by the explicit scene-referred mode in PR 3.
- `MAX_STOPS` raising removed from the plan (2000 nit already fits); `peak_nits` also drives preview; HLG untouched; metadata and MaxCLL split out.
- HDR gate: shared rule, only used clips; PRs 1 and the PQ peak merged; detection deferred; range override moved to its own PR with the proxy caveat; browser PRs depend on #2234; similarity sort flagged as the riskiest.
- Both reviewers stress the CPU/GPU disagreement on negative values and that nothing here has been run; the parity fixture is the first step of implementation, not an afterthought.


## Addendum: HDR10+ and HDR metadata (investigation item, added after v2)

**Prior art.** Searched upstream issues and PRs (open and closed) for HDR10+, HDR10Plus, dynamic metadata, ST 2094, Dolby Vision, MaxCLL and mastering display: no issue and no PR. Nobody has tried it. In the code only the libav side-data constants exist (`video/libav/sys/types.rs:872-887`, including `AV_FRAME_DATA_DYNAMIC_HDR_PLUS`); nothing uses them.

**Correction to PR 1 (verified).** The shipped FFmpeg is an LGPL build (`resources/licenses/FFmpeg-NOTICE.txt`: FFmpeg 9.0.2, BtbN autobuild). Its `avcodec` DLL contains `hevc_nvenc`, `hevc_qsv`, `hevc_amf`, `hevc_mf`, the `av1_*` hardware encoders and `libsvtav1`, but no `libx265` or `libkvazaar`. So the x265 `master-display` tag added in PR 1 only takes effect if a user swaps in a GPL FFmpeg build, which the notice allows. On the shipped build, HDR HEVC export goes through a hardware encoder, which gets colour tags only. PR 1 is still correct, but the mastering metadata for the common case needs the encoder-independent route below.

**Proposed route (to be investigated, then reviewed like the rest).**
1. **Encoder-independent metadata at packet level**, one small module run on each encoded packet before muxing: HEVC prefix SEI NAL units (mastering display colour volume, payload 137; content light level, 144; HDR10+ as an ITU-T T.35 user-data SEI, ST 2094-40), and the AV1 equivalents (metadata OBUs: HDR MDCV, HDR CLL, ITU-T T.35 for HDR10+). This also covers hardware encoders and removes the dependency on x265. Alternative to compare: set `AV_FRAME_DATA_DYNAMIC_HDR_PLUS` side data on frames and see which of `hevc_nvenc`, `hevc_qsv`, `hevc_amf`, `hevc_mf` in n9.0.2 honour it (needs a test per encoder; the hand-written libav bindings have no side-data API yet).
2. **Per-frame dynamic metadata** computed on the GPU from the rendered PQ frame (a luminance histogram pass): maxscl (R, G, B), average maxrgb, distribution percentiles (1, 5, 10, 25, 50, 75, 90, 95, 99, 99.98), targeted system display peak, and a Bezier tone-mapping curve (anchor points) fitted from the actual frame, as in CTA-861 / ST 2094-40. Needs a decision on a simple, defensible curve fit and a scene-cut policy (per frame vs per shot).
3. **Validation** with independent tools: `ffprobe -show_frames` (dynamic HDR side data) and the open-source `hdr10plus_tool` to parse and check the SEI; playback on a display that supports HDR10+ (not available to the author yet, unverified).
4. **Order**: after PR 1; the packet-level MDCV/CLL SEI first (small, useful, needed anyway), HDR10+ second. MaxCLL/MaxFALL come from the same histogram pass.

**Open questions.** Does HDR10+ add value over static HDR10 for a graded 2000-nit master (it helps displays that tone-map down)? Licensing and logo terms for HDR10+ (implementing the metadata may need an adopter agreement; not checked, must be before any PR). Maintainer appetite: it adds a metadata writer and a GPU pass, so it would need to be small and well isolated. Which containers carry it reliably (MP4, MKV). Scope limit: video only; stills use gain maps.

**Not done in this session:** no code for any of this; the shipped-build encoder list comes from string searches in the DLL, not from running the encoder probe.


## Addendum: earlier Codex work (`RapidRAW-HDR/CLAUDE_HDR_HANDOVER.md`, read 2026-12-05)

**What it did.** On branch `hdr-work` (uncommitted, not pushed) it removed the HDR source check completely: `VideoExportSection.tsx` always shows the Dynamic Range control and `videoExport.ts` no longer forces SDR from source metadata. It built a release exe (`H:\RapidRAW-HDR-build	argetelease\RapidRAW.exe`) and exported a 30 s 4K clip (`P1164757`, H.264 4:2:2 10-bit, full range, tagged BT.709) as AV1 with HDR10 selected on a GPU encoder.

**What that test shows.** Output tags: AV1 `yuv420p10le`, limited range, BT.2020nc, ST 2084. No mastering-display or content-light metadata is visible in ffprobe, which matches the addendum above: hardware encoders get colour tags only, so packet-level MDCV/CLL is needed. Luminance sampled from six downscaled frames: max about 546 nits, median about 51, pooled 99th percentile about 411 (approximate, no MaxCLL). These numbers say nothing about accuracy: the test timeline's input log was **not confirmed** to be V-Log, the grade included a Leica LUT that may be SDR-oriented, and the timeline was unsaved. Codex itself says not to read it as proof of a correct V-Log conversion.

**How it relates to this branch.** Same goal, cruder gate: always show HDR versus showing it when a used clip has an HDR tag or a camera log (commit `c6b90558` on `feat/log-luts`). Open question 3 above (should SDR sources be allowed to export HDR) is exactly the difference: Codex's version allows it. Codex's two-file diff is superseded by the branch commit; nothing else in its diff needs to be kept. Its measuring script (`hdr_test_measure.py`: decode PQ to nits via the ST 2084 EOTF, BT.2020 luma) is a usable start for the parity fixture.

**Its suggested next step matches the plan:** a short reproducible timeline with V-Log input explicitly confirmed and a neutral grade (no LUT), render 10-bit PQ, compare against an independent V-Log/V-Gamut to BT.2020/PQ reference at matching frames, then repeat with a look (accounting for the LUT's input/output transform). Also still wanted by the user: adjustable 1000/2000 nit targets (done in `c6b90558`, untested) and adjustment layers.

**Not verified here:** I did not run Codex's exe or its export, and the custom build does not contain `c6b90558`.


## Addendum 2: preview, scopes and mastering target (measured 2026-12-05 on a Samsung S95F)

**How the preview headroom works.** `display::frame_output` gives `min(4 stops, display max luminance / Windows SDR white)`. Windows reports the S95F as MaxLuminance 1960 nits, MaxFullFrame 1930, SDR white 252 nits, so headroom is 7.8x (about 1580 nits in 203-nit units). Detection is correct. The monitor query (`platform/monitor.rs`) logs these values as `[hdr] display reports ...` (temporary diagnostic, remove before any PR).

**Scope axis.** The analytics frame is the output-curve-encoded value divided by the encoded peak, and `AnalyticsFrame::into_srgb` re-encodes any non-sRGB space as sRGB, so the vertical axis is **sRGB-encoded, not linear**. SDR white sits at `1/peak`; an absolute brightness sits at `encode(nits/203) / peak`. The scope labels (203 nits line, 500/1000/2000/4000/10000 ticks, peak at the top) use that. The first version assumed a linear axis and showed 492 nits at the top; the right value was about 1580. Not verified for a wide-gamut (Rec.2020) preview, where the extra decode step may shift the labels.

**Reference white.** The preview puts SDR white at the Windows level (252 nits here). The export uses 203 nits (BT.2408). At the same pixel value the screen is about 24% brighter than the PQ file will be. Scope labels use the export convention (203).

**Mastering target (new requirement).** Like Blender's view transform choice (SDR, HDR 500/1000/2000/4000 nits), the project has one target, and it sets both the export peak and the preview/scope headroom. Implemented as: when Dynamic Range is PQ, the chosen peak (1000/2000/3000) is sent with `set_preview_target_nits`, and `frame_output` uses it instead of the display limit. The display clips what it cannot show; the scope reads the full range. Setting it to HLG or SDR returns to following the display. Limits: `MAX_STOPS` 4 is about 3250 nits, so 4000 nits would need that raised; the target is not yet stored in the project file; a per-window (viewer) limit is not handled; a manual display peak override for TVs that under-report is not built.

**Export is independent of the display.** `video/export.rs` builds the headroom from the requested PQ peak and never calls `frame_output` or the display limits, so a 2000 nit export is not capped by a 1000 or 1960 nit monitor. Verified by reading the code, not yet by measuring an export.

**Still open.** Log-to-log look mode (not built, V-Log-in/V-Log-out LUTs still render wrong), HDR export of the Lumix clip with the new peak (not run), parity fixture, packet-level MDCV/CLL and HDR10+ (licensing unchecked), Blender add-on limited-range read of V-Log (about 0.6 stop), `isCameraLut` filename regex, RapidRAW favourites to per-library settings, Blender list footer, Blender fade hang. Dev only: Windows reserves ports 1336-1435, so the dev server needs a port other than 1420 (local `VITE_DEV_PORT` change, not for a PR).


## Addendum 3: Codex 6.2 sol reviews of the built features (2026-12-06) and what was done

Each feature was reviewed read-only against its commits. All three came back "request changes". Status:

**Log-to-log look (7064e8df).**
- Fixed: mode 2 used Rec.709 primaries on both sides of the LUT; it now uses V-Gamut (`WORKING_TO_VGAMUT` / `VGAMUT_TO_WORKING` in the shader prelude, from `camera_log.rs`). Output code is capped at 1.2 so a stray cube value cannot overflow, zero intensity skips the LUT.
- Fixed: a look named like a log conversion ("V-Log Look.cube") was locked out of video projects, which made this mode unreachable. A name is a camera LUT only when it names a standard picture (709, 2020, sRGB, SDR, video, display, gamma, BT.x) after "to", or anywhere in the name when there is no "to".
- Kept on purpose: the decode clamps below-black to 0 (the pipeline after it is non-negative scene light). Codex notes this drops valid below-black detail; revisit if the tone mapper learns negatives.
- Open: Basic SDR path clips highlights a look pushes above reference white (applies to the existing scene-LUT path too).

**Preview target, scope, display marker (5979345b, 206f672c).**
- Fixed: the target no longer leaks: it is applied only while a video project is open and the export would really be PQ (HDR source plus a PQ-capable encoder). Failed writes are retried and stale responses ignored. Closing a viewer refreshes the display cap.
- Fixed: the cap label mixed two nit scales. It now reads the scope scale first, with the panel's real figure in brackets: `display max 1580 nits (panel 1960)`.
- Open (P1): wide-gamut previews. `into_srgb` decodes after the readback divided by the encoded peak, so for a Rec.2020 preview the labels are wrong (2000 nit target reads about 2560). The sRGB case measured here is right. Needs the peak division moved after the conversion.
- Open (P1): with an SDR display or an SDR viewer open, the PQ target is ignored and the preview follows the SDR curve, while the export still uses PQ.
- Open (P2): two HDR windows can mix one monitor's ratio with the other's SDR white; macOS ratio is potential EDR; Wayland gives real peak luminance that is discarded.

**Export PQ and gate (c6b90558, f4d227ab).**
- Fixed: a saved PQ choice showed as selected while the export silently fell back to SDR. The control now shows the effective mode (SDR when the source or encoder does not qualify).
- Fixed: peak request is clamped to 203..10000 nits and the render headroom now comes from the peak itself (`Headroom::from_peak_nits`), so 4000 nits renders at 4000, not at the 4-stop cap. 4000 is a new choice.
- Open (high): HDR10 metadata depends on the encoder. Only libx265 gets mastering display (hard-coded Rec.2020 primaries); the shipped FFmpeg has no libx265, and nothing writes MaxCLL/MaxFALL. Hardware HEVC/AV1 export PQ with no mastering metadata. Plan: attach `AV_PKT_DATA_MASTERING_DISPLAY_METADATA` and `AV_PKT_DATA_CONTENT_LIGHT_LEVEL` as stream side data for the muxer (mdcv/clli boxes), render ceiling kept separate from mastering display characteristics, MaxCLL/MaxFALL measured from the render. Not built; needs the FFI bindings and a test against ffprobe.
- Open (high): the gate scans hidden tracks, audio and unreachable sequences and ignores the export range; evaluate the visible video contributing to the exported interval.
- Open (medium): the ProRes capability probe tests one mode; check `prores_ks` writes primaries/transfer in frame headers.
- Not needed here: range override. RapidRAW already honours the stream's full-range flag for camera-log decoding (`code_range`), so the pc-flagged Lumix files decode correctly.
