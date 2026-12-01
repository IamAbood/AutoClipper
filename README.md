# Clipper

Paste a video link → get short clips of the best moments, with word-by-word captions and an
animated character. Then tweak each clip and export it.

**Windows 10/11 only. No account, no cloud, no AI scoring** — clips are picked by fixed rules
(how loud it gets, how fast chat moves, keywords, YouTube's "most replayed" graph). The only
machine-learning part is Whisper, which turns speech into text on your own PC.

> Only clip content you own or have permission to use.

---

## For friends: install and use

### 1. Install
1. Get `Clipper_0.4.0_x64-setup.exe` from whoever sent you this.
2. Double-click it. Windows SmartScreen may say *"Windows protected your PC"* because the app
   isn't code-signed → click **More info → Run anyway**.
3. The installer asks **who to install for** ("Anyone" installs into Program Files and needs admin;
   "Only for me" needs no admin) and **where** — you can pick any folder, e.g. `D:\Programs\Clipper`.

### 2. First run (one time, ~10 minutes)
1. **Choose a data folder.** Clipper suggests one on a non-system drive. Tools, the speech model
   and downloaded videos all go there. Only a tiny `settings.toml` stays in AppData.
2. Optional: in **Settings → Speech recognition**, pick a smaller model (`small` or `base`) if your
   PC is slow or has no NVIDIA GPU. Smaller = faster but less accurate. Other ways to go easy on a
   slow PC, all in the same section:
   - **Use YouTube's own captions** (on by default): YouTube videos with auto-captions skip speech
     recognition entirely and are transcribed in seconds.
   - **Gentle mode**: tools run at low priority and speech recognition uses fewer CPU cores.
   - **What to transcribe → Only around the picks**: transcribes about a minute around each rough
     pick instead of the whole video (transcript search only finds text near the picks).
3. Click **Download and set up**: about **2.5 GB** with an NVIDIA GPU, **1.8 GB** without.

### 3. Make clips
1. Paste a link (YouTube, Twitch VOD or clip, Kick, or most video sites) and click **Check link**.
   You'll see the title, length, and whether chat replay / "most replayed" data exists.
2. Choose how many clips and the language (Auto / English / Arabic), then **Find clips**.
   Long streams take a while — downloading plus speech recognition. You can cancel any time.
3. You get a list of clips. Each shows **why** it was picked (coloured bars per signal), **why it
   starts and ends** where it does, and a mood tag (😂 funny / 🔥 hype / 😱 shocking) from chat and speech.
   Clips are as long as the moment (10 s – 3 min by default).
4. **Rough picks** show up while speech recognition is still running (open the job from the list);
   the final clips replace them automatically.
5. 👍 / 👎 on a clip teaches Clipper your taste: it shifts the signal weights a little each time.
6. **Find a moment yourself**: search for any word said in the video and click **Make clip**.
7. **Title ideas** under each clip (a catchy line from the clip, a mood title, hashtags): click to copy.
8. **Chapters** for long videos (where the topic changes): **Copy for YouTube description**.
9. **Use for this video**: untick signals that don't fit (e.g. Chat on a stream with spammy chat),
   then **Re-run analysis**.

More ways in:
- **Open video or audio file…** clips a recording on your PC (e.g. from OBS). Audio files (MP3, WAV,
  M4A…) such as podcasts get a plain background picture; the character and captions do the rest.
- **Add several links at once** queues them; they're processed one after another. **When done** can
  sleep or shut down the PC after the queue (shutdown waits 60 s; run `shutdown /a` to cancel).
- **Watched channels**: add a channel link and Clipper clips new uploads automatically while it's open
  (checks every 30 minutes).

### 4. Edit a clip
Click **Edit**:
- **Play / Space** to preview; drag the yellow handles on the timeline or type start/end times.
  You can extend past the auto-picked range.
- **9:16 vertical**: drag the picture sideways to choose what's in frame, or **Auto-follow action**
  to let the crop follow the movement.
- **9:16 whole picture, blurred background**: the full 16:9 picture in the middle, with a blurred
  copy filling the rest of the frame (nothing gets cropped off).
- **9:16 split**: two people (podcasts) or facecam + gameplay. Drag the yellow box onto the top
  person, drag the picture for the bottom one, and set the size with **Top part size** (50/50 for
  podcasts). Under **Who's on screen**, move the playhead and pick *Both*, *Top person only* or
  *Bottom person only*: the clip cuts to that view from there on. Marks show in blue on the timeline.
- **Platform** (TikTok / Shorts / Reels) trims to the length limit and shows in red where the app's
  buttons will cover the video.
- **Hook text** at the top, **Zoom on loud hits**, caption styles (Classic / Pop / Bounce / Boxed),
  **emoji on keywords**, **background music** that gets quieter while people talk, and **Cut pauses**
  (silences are cut out when rendering; the live view still shows them).
- **Style presets**: **Save this style…** stores the layout, captions, character, music and other
  settings under a name; pick it on any other clip to apply it in one go.
- **Character**: drag it to move, drag the yellow corner to resize, or untick *Character*.
- **Captions**: fix any word in the word list (timings stay). Empty a word to remove it.
- **Render preview** makes a quick low-res version showing exactly what the export will look like.
- Changes save automatically. **Reset to auto** goes back to the original clip.

### 5. Export
Back on the clip list, tick the clips you want, choose formats and a folder, then **Export**.
**Export everything** does every clip in every format; **Make compilation** joins the ticked clips
into one video with crossfades.

| Format | What you get |
|---|---|
| MP4 | Finished video with captions + character burned in |
| SRT | Caption file |
| Clipper project | `.clipproj` — reopen later with **Open project…** on the home screen |
| Premiere / Resolve | Folder with an XML timeline (source video with in/out points), captions SRT and the character as a transparent `.mov` overlay. In Premiere: *File → Import* the XML. In Resolve: *File → Import → Timeline*. |
| Thumbnail | JPG of the clip's loudest moment with the hook text (or video title) on it |
| CapCut kit | Folder with a clean MP4 (no captions), SRT, transparent character `.mov`, and a README with import steps. (CapCut's own project format is private/encrypted, so Clipper doesn't write CapCut projects.) |

### Your own character
A character pack is a folder with `manifest.toml` and PNGs (transparent background, all the same size):

```
my-character/
  manifest.toml      name = "My Character"
  idle_closed.png    required: eyes open, mouth closed
  idle_open.png      optional: mouth open (talking)
  blink_closed.png   optional: eyes shut, mouth closed
  blink_open.png     optional: eyes shut, mouth open
  scream.png         optional: very loud moments
```
Missing optional images fall back to the closest one. Import it in **Settings → Character → Import pack…**.
The mouth opens when the audio gets louder than the "open" threshold, blinks happen every 2–6 s,
and it bounces on sudden loud sounds — all adjustable in Settings.

### Managing space
- Each job keeps the full downloaded video (long streams: 1–3 GB per hour). The home screen shows
  each job's size; **Delete** removes it (exports you made are kept). **Folder** opens it.
- **Settings → Folders → Move to another folder…** moves all Clipper data to another drive and restarts.

### When something goes wrong
- Errors show a one-line message; click **Show tool output** for the details.
- **Settings → Folders → View log** opens `clipper.log` — send it along when asking for help.
- Missing chat or "most replayed" data is normal; Clipper just uses the other signals.

---

## For developers

Cargo workspace:

| Path | What |
|---|---|
| `crates/core` | Pipeline library: tools, download, transcription, signals, scoring, rendering, export. No UI. |
| `crates/cli` | `clipper` CLI over core — every stage can be run on its own. |
| `app/` | Tauri 2 app; `app/src-tauri` is the Rust backend, `app/src` the Svelte 5 frontend. |

### Prerequisites
Rust (stable, MSVC) and Node.js. Nothing else: there's no C/CUDA toolchain. External tools are
pinned, SHA-256-verified downloads (see `crates/core/src/tools.rs`).

### Build and test
```powershell
cargo build; cargo clippy --workspace --all-targets; cargo test --workspace
cd app; npm install; npx tauri dev      # run the app
npx tauri build                         # -> target\release\bundle\nsis\Clipper_*_x64-setup.exe
```
Set `CLIPPER_HOME=D:\SomeFolder` to keep settings and data out of `%APPDATA%` while developing.

### Releasing (auto-update)
On GitHub: **Releases → Draft a new release**, create a tag like `v0.3.0`, and click **Publish**.
The `Release` workflow builds the installer with the tag's version, signs it, and attaches it with
`latest.json` to that release. Installed apps check on start and show **Update and restart**.
It needs the repo secret `TAURI_SIGNING_PRIVATE_KEY` (the minisign key whose public half is in
`tauri.conf.json`). Losing that key means existing installs can no longer verify updates.

### CLI
```
clipper setup [--model NAME]
clipper download <url>
clipper jobs
clipper transcribe <job> [--model M] [--lang auto|en|ar]
clipper analyze <job> [--count N]
clipper render <job> <clip> [--aspect 9:16|16:9] [--quality proxy|full]
clipper export <job> <clip> <folder> [--formats mp4,srt,clipproj,fcpxml,capcut]
clipper compile <job> <clip,clip,...> <out.mp4>
clipper caption-test <out.png>      # renders an Arabic + Latin caption sample
```

### How clips are chosen
1. Per-second signals, each a z-score over the whole video: loudness spikes vs a 60 s rolling
   baseline; chat messages/s (+ weighted emote/keyword hits) vs a 2 min baseline; weighted
   transcript keywords; YouTube heatmap; bursts of short words while the audio is loud; audio reactions (sudden loud after silence,
   sustained screaming, laughter-like fast loudness pulses).
2. Combined score = Σ weight × clamp(z, 0, 6), smoothed over 3 s.
3. Repeatedly take the highest remaining peak. Grow left and right while the score stays above
   `baseline + sustain × (peak − baseline)`, tolerating dips up to `max_gap` seconds. Add
   pre-roll, snap to sentence/word boundaries, then enforce min/max length (if too long, keep the
   max-length window with the highest total score). Clips never overlap.
4. `candidates.json` records each signal's contribution and the reason for every boundary.

### Notable choices
- **Transcription uses whisper.cpp's prebuilt `whisper-cli`** (CUDA build on NVIDIA machines,
  CPU build otherwise; it falls back to CPU if the GPU fails), not the `whisper-rs` crate. This
  means no CUDA toolkit, CMake or LLVM is needed to build, and friends get GPU speed without
  installing CUDA. Silero VAD skips music and silence to prevent invented text. Long audio is
  done in 10-minute cached chunks.
- **deno** is a pinned tool because yt-dlp needs a JavaScript runtime for full YouTube support.
- Captions: one ASS event per word with the current word recoloured. This is karaoke timing
  without `\k` sweeps, which break on right-to-left text. Fonts: bundled Noto Sans + Noto Sans
  Arabic (SIL OFL, `assets/fonts/OFL.txt`).
- Avatar frames are drawn with the `image` crate and piped to ffmpeg as raw RGBA. No PNG
  sequences are written to disk.
