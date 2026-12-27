# Audio: voice and music

Part of [spec.md](spec.md). The crate `isonomic-audio`.

The audio.cpp server (`audiocpp_server`, Apache-2.0) runs one model: a
voice (Kokoro, `kokoro_tts`) or music (ACE-Step, `ace_step`). Its
lifecycle is the worker's ([spec-worker.md](spec-worker.md)).

## How it is started

- **Socket.** The server takes no secret, so it listens on a Unix socket
  in a private folder (`AudioConfig::socket_dir`), with
  `--host unix:<path>`. No port is opened.
- **One model.** `--task`, `--family` and `--model` name the one model file,
  served under the id `model` (`--model-id`, `MODEL_ID`).
  `--max-loaded-models 1`. Its web pages are off (`--no-ui`).
- **Health.** `GET /health`, which the server answers on a thread of its
  own, also during a job. Each probe may take 10 s (`PROBE_TIMEOUT`), not
  the worker's 2 s, since a job may keep every core busy.
- **Backend.** Always passed, since the server's own default is CUDA:
  `metal` on macOS, `cpu` elsewhere (`Backend::for_this_machine`).
- **Owned arguments.** `RESERVED_ARGS` may not be set as extras: where it
  listens, what it loads and with how many threads, every option that
  would open it to others (web pages, cross-site access, other listeners),
  let it fetch or install models, or load more than one, and those that
  make it print and exit (`-h`, its only short option, among them).
- **eSpeak.** Kokoro reads text with eSpeak-ng. The server must be built
  with `AUDIOCPP_STATIC_ESPEAK=ON`, with `espeak-ng-data.bin` beside the
  binary, where it is found with no option. Japanese also needs UniDic and
  is not offered.
- **Model files.** Each model is one GGUF from `audio-cpp/audio.cpp-gguf`.
  Kokoro needs the files published on or after 22 Sep 2026 for its speed
  control; the pinned revision is from 24 Dec 2026.

## Requests

- `AudioWorker::speak(SpeechRequest)`: `POST /v1/audio/speech` with
  `model`, `input`, and `voice`, `language` and `speed` when set; the
  answer is a WAV file.
- `AudioWorker::make_music(MusicRequest)`: `POST /v1/tasks/run` with
  `request: {text, task_route: "text2music", lyrics, duration_sec, seed}`;
  the seed is sent as text so a large one keeps every digit. The answer's
  `audio` is a Base64 WAV file (16-bit, as the API says; the 512 MiB cap
  also fits 32-bit). A length is more than 0 and at most ten
  minutes (`MAX_MUSIC_SECS`), so its answer stays under the cap; any other
  is `Refused` without asking the server.
- Requests take turns, one at a time per worker, as the server runs one
  job at a time. Each starts the server if needed and keeps the model
  loaded while it waits and until its answer is in. Its own turn lasts at
  most `request_timeout` (30 minutes by default,
  `DEFAULT_REQUEST_TIMEOUT`, on the supervisor's clock); a request still
  waiting then fails and the server is stopped, so a hung server neither
  holds the model forever nor makes later requests wait behind its job;
  the next request starts a fresh one (unless the server has meanwhile
  been restarted, and so is not busy with that job). A request whose
  caller gives up once it has been sent does the same: the server is
  stopped, and the turn is kept until it is gone, so the next request
  neither waits behind the unwanted job nor reaches a server being stopped. An answer must start as a WAV file does (`RIFF`,
  `WAVE`) and is at most `MAX_ANSWER_BYTES` (512 MiB).
- A 4xx answer of type `invalid_request_error` (an unknown voice, an option
  the model does not take) is `AudioError::Refused`; any other failure is
  `AudioError::Failed`. Speech from a music model, or music from a voice,
  is `AudioError::WrongJob` without asking the server.

## Not done yet

- The engine `audio-cpp` stays `ready: false` in the catalogue: the runner
  has been tested only against a stand-in for the server, never the real
  one, and apps must know the voice and music kinds before it shows them.
- No streamed speech, voice cloning, or other ACE-Step routes.
