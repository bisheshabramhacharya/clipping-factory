# Clipping Factory

Turn a podcast into captioned vertical clips on your computer. Preview each candidate in the original recording, read the exact words, and render just the ones you want to share.

[![CI](https://github.com/bisheshabramhacharya/clipping-factory/actions/workflows/ci.yml/badge.svg)](https://github.com/bisheshabramhacharya/clipping-factory/actions/workflows/ci.yml)
[Install](#install-on-apple-silicon) · [Make a clip](#make-your-first-clip) · [Improve captions](#transcription-and-language) · [Troubleshoot](#troubleshooting) · [Developer guide](#development)

![Six vertical podcast clips in the local studio](docs/assets/studio-results.png)

**Runs locally by default.** Whisper transcribes speech, the built-in ranker reads the transcript, and FFmpeg renders the results. No account or paid API key is required. After setup, the default workflow works offline.

## Install on Apple Silicon

You need [Homebrew](https://brew.sh), [Rust with Cargo](https://rustup.rs), and Git. Use the full FFmpeg build for caption support. Whisper's command-line tool and its speech model are separate downloads.

```bash
git clone https://github.com/bisheshabramhacharya/clipping-factory.git
cd clipping-factory
brew install ffmpeg-full whisper-cpp

# Download the multilingual base model once, about 148 MB.
mkdir -p "$HOME/.clipping-factory/models"
model="$HOME/.clipping-factory/models/ggml-base.bin"
if [ ! -s "$model" ]; then
  curl -fL --retry 3 -o "$model.part" \
    https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin &&
    mv "$model.part" "$model"
fi

cargo run --release --locked
```

The first build takes a while. The studio opens at [localhost:4571](http://localhost:4571). Keep the terminal open while you work. Press **Ctrl+C** there to stop the server. To launch again, run `cargo run --release --locked` from the repository root.

**Linux** users need Rust, FFmpeg with the `ass` filter, FFprobe and [whisper.cpp](https://github.com/ggml-org/whisper.cpp). Build the `whisper-cli` target in the whisper.cpp checkout, set `CF_WHISPER_BIN` to its executable, then run the model download and Cargo steps above from Clipping Factory.

## Make your first clip

1. Drop an MP4 or M4V into the studio. Choose a recording with clear speech, up to four hours long, that you have permission to process.
2. Pick **Fill** to crop around the speaker or **Fit** to keep the whole picture over a blurred background. Fit works well for screen recordings and slides.
3. Leave **Focus** blank for general highlights, or type a topic like `pricing`. **Length** nudges ranking toward a platform's preferred duration. It does not impose a hard limit.
4. Click **Make clips**. With review on, each candidate shows the headline, source range, transcript, score and reason. Press **Play** to check the context before spending time on a render.
5. **Drop** weak candidates and choose **Render kept**. **Render more** lets you return for another candidate without redoing ready clips.

| While reviewing | Key |
|---|---|
| Move between candidates | ↑ / ↓ |
| Open or close the preview | Space |
| Drop / bring back | D / K |
| Render kept candidates | Enter |

A video shorter than 20 seconds becomes one full-length captioned clip. Longer recordings can return zero clips. The studio explains rejections, including missing context, incomplete endings, overlap with a stronger candidate and cuts too close to a scene change.

## Transcription and language

Use **Auto-detect** with multilingual weights. Pick **English** explicitly to use installed English-only weights when both types are available. If only English weights are installed, Auto-detect falls back to English. Other languages require a multilingual model.

- Start with `ggml-base.bin`. For English speech, try `ggml-small.en.bin` if names or technical terms need work. A larger model may take longer.
- The studio searches `~/.clipping-factory/models/`, `./models/`, `../models/` and `~/.cache/whisper.cpp/`. To pin a file, set `CF_WHISPER_MODEL`. A request that requires multilingual weights can still switch models.
- Recognized model names enable Whisper's word alignment. When alignment is unavailable, the studio falls back to token offsets. Review names, numbers and low-confidence passages before sharing.

**Changing the edit?** A new project can reuse an intact local transcript if the extracted audio, Whisper executable, model weights, language, alignment preset and thread count match. An identical upload can also reuse a verified scene scan. A different video with the same audio still needs its own scene analysis. The studio ranks candidates again using your new settings.

Fingerprints live with the project. Old projects without fingerprints continue to open. Deleting a project removes its fingerprints, and other projects retain their own copies.

## Captions and exports

<p align="center">
  <img src="docs/assets/clip-details.png" alt="Clip previews with speaker framing and highlighted captions" width="620">
</p>

Choose **Impact** for bold highlights, **Clean** for grouped captions, **Pop** for individual words or **Cinema** for fading lines. Restyling uses the saved uncaptioned render. You can edit caption text and change the accent color on each result.

By default, each clip is a continuous excerpt. **Auto-cut** can remove silence and fillers. **Zoom cuts**, a **Hook title** and a **Progress bar** are optional. Speaker framing uses fixed views with cuts between them. When it cannot find a usable face, the studio shows the full frame.

Look in `~/Downloads/Clipping Factory/<source-name>/` for the export pack.

| File | Contents |
|---|---|
| `.mp4` | 9:16 H.264 video, up to 1080×1920, with burned captions and AAC audio |
| `.srt` and `.vtt` | Timed subtitles |
| `.meta.json` | Title, description, hashtags and source information |
| `.jpg` | Poster frame |

The studio keeps the source, transcript, decisions, render manifest and base clips in `~/.clipping-factory/projects/<project-id>/`. It removes temporary audio after transcription. **Retry** resumes interrupted work from saved artifacts.

## Troubleshooting

| Symptom | What to check |
|---|---|
| Browser stays closed | Open [localhost:4571](http://localhost:4571) and check the startup report in the terminal. |
| Missing captions filter | Install `ffmpeg-full`. Check that **ASS captions** reads `ok` on startup. |
| Missing model | Check the file is complete and ends in `.bin`. A `.part` file is an unfinished download. |
| Wrong language | Install multilingual weights and choose the spoken language when starting a new project. |
| Few useful candidates | Check the transcript and try a more specific Focus. Inspect the rejected candidates for the rule that ruled each out. |

See the [runbook](docs/RUNBOOK.md) for startup, configuration and service management.

## Configuration and privacy

The server listens on `127.0.0.1` and has no login. Local ranking is the default. **AI connection** is disabled in the studio. Optional backend integrations support a local OpenAI-compatible server, OpenAI and Anthropic. Configuring a provider can send transcript excerpts and editorial instructions to that endpoint and may incur charges. The video stays local.

| Environment variable | Purpose |
|---|---|
| `CF_PORT`, `CF_NO_OPEN=1` | Change the port or suppress browser launch |
| `CF_DATA_DIR`, `CF_OUTPUT_DIR` | Move project state or finished exports |
| `CF_FFMPEG`, `CF_FFPROBE` | Select media tools |
| `CF_WHISPER_BIN`, `CF_WHISPER_MODEL`, `CF_THREADS` | Select the transcriber, weights and thread count |
| `CF_RENDER_JOBS` | Limit simultaneous renders. The default is one per four cores, between one and three jobs. |
| `CF_FONTS_DIR`, `CF_FACE_MODEL`, `CF_CAPTION_STYLE` | Override bundled assets or default style |

## Development

One Rust binary serves the [studio](static/) with Axum and Tokio. The [pipeline](src/pipeline.rs) probes the source, extracts audio and runs [transcription](src/transcribe.rs) alongside scene detection. [Selection](src/select/) proposes candidates, [validation](src/validate.rs) checks them, and [framing](src/frame.rs) plans the shots. [Rendering](src/render.rs) keeps a base clip so [captions](src/captions.rs) can change independently.

```bash
cargo fmt --all --check
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
python3 -m unittest discover -s evals/tests
node --test evals/tests/review-saves.test.cjs
for file in evals/*.sh evals/public/fetch.sh scripts/time-run.sh; do bash -n "$file"; done
```

To measure time to review, start the studio and run this from another terminal. Each run creates a project. The report separates fresh analysis from reused work. Omit `--review` to include rendering.

```bash
bash scripts/time-run.sh episode.mp4 --review --runs 3 --poll 0.25
```

Use the [evaluation harness](evals/README.md) to check real media and [the contribution guide](CONTRIBUTING.md) before opening a PR. See the [roadmap](docs/ROADMAP.md), [product requirements](docs/PRD.md) and [security policy](SECURITY.md).

## License

[MIT](LICENSE). Clipping Factory uses [FFmpeg](https://ffmpeg.org), [whisper.cpp](https://github.com/ggml-org/whisper.cpp), [rustface](https://github.com/atomashpolskiy/rustface) and [Inter](https://rsms.me/inter/). See [third-party notices](THIRD_PARTY_NOTICES.md) for bundled assets.
