# speech-to-grok

Desk control for a Home Assistant Voice Preview Edition that runs stock firmware. The program speaks the device native API over Wi-Fi on TCP port 6053. It does not use a USB cable, a cloud webhook, or always-on wake-word capture.

## What it does

`discover` browses `_esphomelib._tcp.local.` and prints each device.

`info` connects, prints device info and the button, event, media player, number, select, switch, and sensor entities, then disconnects.

`run` stays connected. A center-button press starts a voice-assistant pipeline on the device. With audio disabled, the program closes that pipeline at once and runs the single-press action. With the desk firmware, the button event entity reports `press_start` when the center button is pressed and `press_end` when it is released; holding the button works as push-to-talk: the hotkey (`ctrl+d`) is sent once the button has been held for `STG_MIN_PRESS_MS` (default 300), and again when it is released. A press shorter than that, such as a tap, does not start dictation, so dictation cannot fall out of sync. If the device connection drops while the button is held after the start hotkey, the closing hotkey is sent. Two consecutive keystrokes sent to the window are always at least 250 ms apart. Two short taps (each shorter than `STG_MIN_PRESS_MS`) are a double click, like a normal mouse double click, when the second `press_start` comes at most `STG_DOUBLE_TAP_MAX_GAP_MS` (default 500, formerly `STG_DOUBLE_TAP_MS`, still accepted) after the first `press_end`; there is no minimum gap. A double click enters long mode and sends one `ctrl+d` (dictation on), and the user talks hands-free. In long mode, `dial_turn` sends the closing `ctrl+d` first, then `Return` after `STG_LONG_MODE_SEND_DELAY_MS` (default 800), and long mode ends. A double click in long mode also closes it with one `ctrl+d`. A single short tap alone, outside dictation, is a like: once the double click window has passed without a second press, it types `STG_LIKE_TEXT` (default `👍 ok`) and then `Return` into Grok Bot, for example to answer yes to a yes/no question. A double click therefore never sends a like, and a press that starts inside the window and is then held starts push-to-talk without a like. In long mode, a single short tap still sends nothing. An empty `STG_LIKE_TEXT` disables the like. The text is typed with `xdotool type`, which supports Unicode. As safety nets, a long hold (at least `STG_MIN_PRESS_MS`) in long mode sends one closing `ctrl+d` when released and ends long mode, without starting push-to-talk, and long mode ends on its own after `STG_LATCH_IDLE_MS` (default 60000) without a button event, sending one closing `ctrl+d`; each press restarts that timer. If the connection drops or the daemon stops while latched, the closing `ctrl+d` is sent and the latch is cleared. It reports `dial_turn` when the dial is turned in either direction, which sends `Return` once per turn gesture; further `dial_turn` events are ignored for `STG_DIAL_DEBOUNCE_MS` (default 1500). `double_press`, `triple_press`, and `long_press` are no longer emitted by the desk firmware and stay deferred. Other dial state changes are only logged. The connection retries with backoff from 1 second up to 30 seconds. Ctrl-C and SIGTERM close the socket and remove virtual audio devices.

`call` is `run` with the audio bridge enabled.

`test-hotkey` locates the X11 window. `--dry-run` prints the match and does not send keys. Without `--dry-run` it focuses the window and sends the configured chord.

The default window match is title `Grok Bot` and class `grok-bot`. When several windows share that title and class, a window whose role is `browser-window` is preferred.

## Build and test

Rust 1.85 or newer and `protoc` are required. Audio mode also needs `pactl`, `pw-play`, `pw-record`, and `ffmpeg` built with libmp3lame.

```sh
make build
make test
make lint
make deny
```

`make lint` rejects the Unicode em dash, then runs `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings`.

## Configuration

Settings come from the environment. A file at `~/.config/speech-to-grok/env` is loaded first, then `./.env`. Existing environment variables are kept. See `.env.example` for every `STG_*` name.

The Noise key is a base64 string of 32 bytes. In Home Assistant, open Settings, Devices & services, and the ESPHome device. The same value is in the device YAML under `api:`, `encryption:`, and `key:`. Copy it into `STG_NOISE_KEY`. Leave the variable empty for a plaintext API. Do not commit the key. Logs print `<redacted>` instead of the key.

Actions are `hotkey`, `escape`, `return`, `volume_up`, `volume_down`, `call`, and `ignore`. `hotkey` sends `STG_KEY_COMBO` (default `ctrl+d`). `call` toggles the audio bridge.

`DISPLAY` and `XAUTHORITY` must point at the X11 session so the window helper can see it.

## Run

```sh
speech-to-grok discover --timeout 5
speech-to-grok info
speech-to-grok test-hotkey --dry-run
speech-to-grok run --dry-run
speech-to-grok run --enable-audio
speech-to-grok call
```

`--dry-run` logs the resolved action and does not send keys, change volume, load PipeWire modules, or tell the device to play a URL.

## PipeWire audio

Audio mode loads three modules and removes them on exit:

- null sink `speech_to_grok_mic`, described with `STG_VIRTUAL_MIC_NAME`
- remap source `speech_to_grok_mic_src` fed by that sink's monitor
- null sink `speech_to_grok_speaker`, described with `STG_VIRTUAL_SPEAKER_NAME`

Microphone audio from the device is 16 kHz mono signed 16-bit little-endian PCM. It is written into the mic sink only while a voice-assistant session is open. Play desktop audio to the speaker sink. Its monitor is encoded to 64 kbit MP3 and served at `http://<advertise-host>:<port>/speaker.mp3`. The device media player is told to play that URL.

Stock firmware decodes FLAC and MP3. This program serves MP3. It does not serve WAV, Ogg, AAC, or HLS. The device must be able to reach the advertise host and port. When `STG_AUDIO_ADVERTISE_HOST` is empty, the program uses the local address of a UDP socket aimed at the documentation range.

## systemd

`contrib/speech-to-grok.service` is a user unit. The build does not install or enable it.

```sh
mkdir -p ~/.config/systemd/user ~/.config/speech-to-grok
cp contrib/speech-to-grok.service ~/.config/systemd/user/
cp .env.example ~/.config/speech-to-grok/env
systemctl --user daemon-reload
systemctl --user enable --now speech-to-grok.service
```

The unit runs `/opt2/speech_to_grok/target/release/speech-to-grok run` (`cargo build --release`), reads `%h/.config/speech-to-grok/env`, and sets `DISPLAY=:0` and `XAUTHORITY=%h/.Xauthority`. It starts with the graphical session (`WantedBy=graphical-session.target`) and appends its output to `/tmp/speech_to_grok-live.log`.

## Limits

The microphone path is 16 kHz mono PCM and exists only during a voice-assistant session started by the center button. There is no always-on wake word. The speaker path is an HTTP MP3 stream. The program talks to the device over Wi-Fi only.

## License

Apache-2.0, see [LICENSE](LICENSE).
