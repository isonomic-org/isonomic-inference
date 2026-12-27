# Image: pictures and video

Part of [spec.md](spec.md). The crate `isonomic-image`.

The stable-diffusion.cpp server (`sd-server`, MIT) runs one model of three
files: Z-Image Turbo (pictures), FLUX.2 klein (pictures and edits) or
Wan 2.2 TI2V 5B (video from text or a first frame). Its lifecycle is the
worker's ([spec-worker.md](spec-worker.md)).

## How it is started

- **Socket.** The server takes a key but has no need of one here: it
  listens on a Unix socket in a private folder (`ImageConfig::socket_dir`),
  with `--listen-ip <path>`; a path ending in `.sock` makes it use a
  socket. No port is opened.
- **One model, three files.** `--diffusion-model` (the weights), the text
  encoder (`--llm` for Z-Image and FLUX.2 klein, `--t5xxl` for Wan) and
  `--vae` (the decoder). The memory gate is asked about all three.
  `--eager-load` reads them before the server listens, so an answer means
  a loaded model and a file it cannot use fails the start. A start may
  take 5 minutes (`START_TIMEOUT`).
- **Folders.** Every folder it reads or writes is named, so none is left
  at its default, the folder it starts in: models, scripts, output, LoRAs,
  embeddings and upscalers (`--model-dir`, `--dgl-dir`, `--output-dir`,
  `--lora-model-dir`, `--embd-dir`, `--hires-upscalers-dir`) are folders
  of those names in `ImageConfig::work_dir`, made before each start. A
  LoRA named in a prompt (`<lora:NAME:w>`) would still be loaded from any
  path NAME gives, so a prompt that names one is `Refused` before the
  server is asked. Each, and `work_dir`,
  must be a real folder of this user's that no one else can enter, as the
  socket folder must; one with wider permissions, or a link, fails the
  start. The server is given the folders as checked, links resolved.
  Nothing is read from or written to the folder it starts in. Its media
  pages are off (`--no-media-view`).
- **Health.** `GET /sdcpp/v1/capabilities`, which the server answers on
  an HTTP thread without the lock a job holds, so also during a job. Each probe may take 10 s
  (`PROBE_TIMEOUT`), since a job may keep every core busy.
- **Owned arguments.** `RESERVED_ARGS` may not be set as extras, with
  their short forms: where it listens, every file it loads (model parts,
  input pictures, sound and video, prompts read from files), every folder,
  its thread count, every option that would open it to others (keys,
  cross-site access, other machines, other pages) or let it fetch models,
  and those that make it print and exit. The list is checked against the
  pinned server's option tables.

## Requests

- `ImageWorker::make_image(ImageRequest)`: `POST /sdcpp/v1/img_gen`. With
  `image` set it is an edit, sent as a reference picture (`ref_images`),
  which only FLUX.2 klein does. The answer is one PNG picture.
- `ImageWorker::make_video(VideoRequest)`: `POST /sdcpp/v1/vid_gen`, from a
  first frame (`init_image`) when `image` is set. 33 frames at 16 a second
  by default, at most 161 (`MAX_VIDEO_FRAMES`). The format is left to the
  server, whose build decides which it can write (WebM, MP4, AVI, or an
  animated WebP picture); the answer names it (`Video::mime_type`).
- Each family's own settings are the default: Z-Image 8 steps, FLUX.2
  klein 4, both without text guidance; Wan 20 steps, guidance 6, flow
  shift 3, at 832 × 480. A request may set the size, steps and seed. A job
  from a picture (an edit, or a video from a first frame) with no size
  keeps the picture's shape (read from its PNG or JPEG header), at no more
  pixels than the usual size; with one side set, the other follows the
  picture's shape. Sizes are in steps of 16 pixels (32 for Wan, whose
  decoder shrinks 16 times before it works on 2 × 2 patches), at most four
  times the usual size in pixels. Steps are 1 to 100 and a video's rate 1
  to 60 frames a second; any other is `Refused`.
- A job is submitted (202, with its id) and asked after
  (`GET /sdcpp/v1/jobs/{id}`, every `poll_interval`, 500 ms by default)
  until it is `completed`, `failed` or `cancelled`. An id that is not
  plain letters, digits, `-` and `_` is not put in a path. A job the
  server may have taken but no one can follow has the server stopped
  (`Settled::Busy`), as it may still be at it: its submission was sent but
  got no answer, or a 202 with no id, or its progress can no longer be read
  (five failed asks in a row, `MAX_POLL_FAILURES`; one lost ask is tried
  again), or it is in a state other than `queued`, `generating` and the
  three ends. A submission answered with an error status, or never sent
  (no connection), leaves the server running.
- Jobs take turns (`Turns`, [spec-worker.md](spec-worker.md#clients-of-a-worker-on-a-socket)),
  each of at most `request_timeout` (an hour by default,
  `DEFAULT_REQUEST_TIMEOUT`). A job that runs out of time or is given up
  on has the server stopped, which ends it; the next starts a fresh one.
- A submission turned down with 400 (a size or picture it does not take)
  is `ImageError::Refused`, its reason read as text or as `{message}`. A full queue, no model, a failed job, or an
  answer that is not a PNG picture or a video is `ImageError::Failed`. A
  job the model does not do is `ImageError::WrongJob` without asking the
  server. An answer is at most `MAX_ANSWER_BYTES` (1 GiB).

## Not done yet

- The engine `sd-server` stays `ready: false` in the catalogue: the runner
  has been tested only against a stand-in for the server, and its speed on
  a Mac has not been measured against other engines.
- No previews while a job runs, no LoRAs, masks or upscaling.
