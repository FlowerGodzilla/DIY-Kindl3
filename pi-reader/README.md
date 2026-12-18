# Pi Reader

An offline touch PDF reader for a Raspberry Pi Zero 2 W and a Waveshare 7" HDMI touch LCD (C).
PDFs are copied onto the SD card from a computer. There is no network code. Pages are drawn
by Poppler (`pdfinfo`, `pdftoppm`); the only Rust dependency is `sdl2`.

**Status:** not built or run on hardware yet. `src/input.rs` is a reconstruction (see its header).

## Parts (USD, approx.)

| Part | Price |
|---|---|
| Raspberry Pi Zero 2 W | $15-17 |
| Waveshare 7inch HDMI LCD (C), 1024x600, USB touch | $44-49 |
| microSD 32 GB | ~$10 |
| 5 V 2.5 A micro-USB supply | ~$8-10 |
| Mini-HDMI + micro-USB OTG adapters | ~$5-8 |
| Core total | ~$82-94 |
| Optional PiSugar 3 battery | $39.99 |

## Setup

1. Flash Raspberry Pi OS Lite (64-bit) with Raspberry Pi Imager. Set Wi-Fi, a username and SSH (install only).
2. Connect mini-HDMI to the panel's HDMI, and the Pi's inner micro-USB port to the panel through an OTG adapter (power + touch).
3. Append `deploy/config.txt.snippet` to `/boot/firmware/config.txt`, copy this project to the Pi, run `bash deploy/install.sh`.
4. Once it works, disable radios:
   ```bash
   printf 'dtoverlay=disable-wifi\ndtoverlay=disable-bt\n' | sudo tee -a /boot/firmware/config.txt && sudo reboot
   ```
5. Add books: tap "Power off" twice, put the card in a computer, copy folders of PDFs into `bootfs/library`.

## Using it

- Tap right third: scroll down a screenful, then next page. Left third: back.
- Swipe sideways to turn pages; up/down to scroll.
- Tap the middle for Back, night/day mode, Fit width and the progress bar.
- Pinch to zoom, drag to pan.

## Notes

- The `bootfs` partition is 512 MiB, leaving roughly 400 MB for PDFs.
- Windows may offer to format the second partition: cancel.
- Renaming a file or folder resets its saved page.
- LCD, not OLED: night mode cuts glare, not power.
- Test on a PC with `READER_WINDOWED=1 READER_LIBRARY=./library cargo run`.
