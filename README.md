# pi-reader

An offline touch PDF reader for a Raspberry Pi Zero 2 W and an HDMI touch screen,
written in Rust.

- **Library on the SD card:** copy folders of PDFs into `library` on the card's
  `bootfs` partition. Each folder is one library.
- **Rendering:** pages are drawn by Poppler (`pdfinfo`, `pdftoppm`) on a background
  thread and shown with SDL2 on KMS/DRM, with neighbouring pages rendered ahead.
- **No network code.** Reading position is saved per book.

## Hardware

- Raspberry Pi Zero 2 W with Raspberry Pi OS Lite (64-bit)
- HDMI touch screen with USB touch (developed for the Waveshare 7inch HDMI LCD (C),
  1024x600)
- Mini-HDMI adapter, micro-USB OTG adapter, 5 V 2.5 A power supply

## Install

1. Append `deploy/config.txt.snippet` to `/boot/firmware/config.txt`.
2. On the Pi, with internet for this step only: `bash deploy/install.sh`
3. Optional, to switch the radios off afterwards:
   `printf 'dtoverlay=disable-wifi\ndtoverlay=disable-bt\n' | sudo tee -a /boot/firmware/config.txt`

## Adding books

Tap "Power off" twice, move the card to a computer, and copy folders of PDFs into
`bootfs/library`. Put the card back and power on.

## Controls

- Tap the right or left third: move a screenful, then to the next or previous page
- Swipe sideways: turn the page. Swipe up or down: scroll within the page
- Tap the middle: Back, night/day mode, fit width, progress bar
- Pinch: zoom. Drag: pan

## Testing on a PC

`READER_WINDOWED=1 READER_LIBRARY=./library READER_DATA=./data cargo run`
(needs SDL2, SDL2_ttf and poppler-utils installed)

## Status

Not yet built or tested on hardware.
