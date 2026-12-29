# Blesk

A fast photo browser for macOS, RAW files included. *Blesk* is Slovak for "lightning" and "flash".

![Browser](docs/browser.png)

## What it does

- **Opens at once.** The preview stored inside a photo is shown first, the full-quality picture replaces it as soon as it is ready. Neighboring photos are prepared ahead.
- **RAW and common formats.** JPG, HEIC, PNG, TIFF, WebP and RAW files from most cameras (ARW, CR2, CR3, NEF, RAF, DNG, ORF, RW2 and others). RAW files are developed by macOS, so support for a particular camera depends on the system.
- **RAW + JPG as one photo.** Files with the same name are shown, rated, renamed and deleted together. Can be turned off.
- **Quick culling.** `P` keeps, `X` rejects, `1`–`5` give stars. Rejected photos can be cleared away at once.
- **Editing that can always be taken back.** Light, color, curves, crop, layers with masks and retouching. The picture itself is never rewritten, only its settings are saved: for RAW files to an XMP file next to the photo, for JPG, TIFF, DNG and PNG into the metadata of the file.
- **Undo.** `⌘Z` takes back ratings, marks, renaming and moving to the Trash.
- **Network disks.** Reads as little as possible and remembers what it has seen.
- **Languages.** English, Slovak, Czech and German.

![Open photo with details and filmstrip](docs/viewer.png)

![Editing](docs/editor.png)

## Download

Get the disk image from [Releases](https://github.com/michaltamas/blesk/releases/latest), open it and drag Blesk to Applications. It is signed and notarized by Apple.

You need macOS 12 or newer and a Mac with Apple silicon (M1 or later). Intel Macs are not tested.

## Building

You need macOS 12 or newer and [Rust](https://rustup.rs) 1.95 or newer.

```sh
git clone https://github.com/michaltamas/blesk.git
cd blesk
sh package/build.sh
ditto target/Blesk-app /Applications/Blesk.app
```

To run it without installing:

```sh
cargo run --release -- ~/Pictures
```

## Shortcuts

Press `?` in the app for the whole list.

| Key | Action |
|---|---|
| `⌘` or `⇧` + click, `⌘A` | Select more photos |
| `0`–`5` | Rating |
| `P` / `X` / `U` | Keep / reject / clear the mark |
| `⌘Z` | Undo |
| `⌘⌫` | Move to Trash |
| `E` | Edit |
| `Z` | Actual size |
| `K` | Keep zoom between photos |
| `I` | Photo details and histogram |
| `T` / `S` | Filmstrip / slideshow |

## Good to know

- A disk without Trash (some network disks) deletes permanently. Blesk always asks first, unless you tick “Don't ask again until I quit Blesk”. Such files can't be returned.
- Keep and reject marks are stored only in Blesk, other programs don't see them.
- Masks that Lightroom selected by AI or by color are not drawn, but they stay in the photo's settings.

## Development

```sh
cargo test --release
cargo run --release -- --bench <folder>       # speed on your own photos, only reads them
cargo run --example samples                   # makes the sample pictures again
```

All pictures in `samples` and `docs` are generated, none of them is a real photo.

## License

[MIT](LICENSE) © Michal Tamas
