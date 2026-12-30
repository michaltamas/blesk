# Blesk

A fast photo browser for macOS, RAW files included. *Blesk* is Slovak for "lightning" and "flash".

![Browser](docs/browser.png)

## What it does

- **Opens at once.** The preview stored inside a photo is shown first, the full-quality picture replaces it as soon as it is ready. Neighboring photos are prepared ahead.
- **RAW and common formats.** JPG, HEIC, PNG, TIFF, WebP and RAW files from most cameras (ARW, CR2, CR3, NEF, RAF, DNG, ORF, RW2 and others). RAW files are developed by macOS, so support for a particular camera depends on the system.
- **RAW + JPG as one photo.** Files with the same name are shown, rated, renamed and deleted together. Can be turned off.
- **Quick culling.** `P` keeps, `X` rejects, `1`–`5` give stars and `6`–`9` color labels that Lightroom reads too. Rejected photos can be cleared away at once.
- **Import from a card.** Copies photos and videos into folders by date, at the same time to a second disk as a backup. Every copy is read back and compared with the original. Nothing is overwritten and the card is never changed.
- **Finding photos.** The search looks through names, keywords, descriptions, cameras, lenses and names of subfolders, in one folder or in everything below it. `W` writes keywords and a description to one or more photos, other programs read them too.
- **Search by content.** Finds a waterfall, a dog or a sign with a text even without keywords. Every photo is looked at once, in the background. Off by default.
- **People.** Puts photos of the same person together, a click shows them all and you can give them names. Known names are offered while you write, `⌘` click takes more faces of the same person at once, strangers can be hidden, and the search finds people by their names. Needs macOS 27, off by default, and everything found can be deleted with one click.
- **Best photos.** Offers the nicest shots of a folder, only a few from every place. Needs macOS 15. It is a help, not a judge: it is unfair to night photos.
- **Smudge or haze.** Finds photos taken through a dirty lens, a window or fog. Needs macOS 27.
- **Suggested keywords.** `W` can suggest keywords by the photo, on macOS 27 with Apple Intelligence a description too (in English or German).
- **Finding your place.** A folder opens where you left it and `⌘↑` selects the folder you came from. Your own folders can be added to Favorites with the right button. Edited photos have their own filter, and when photos are sorted by time, the day is shown while you scroll.
- **Map.** Pins where the photos were taken; the list shows only those from the visible part.
- **Videos.** MP4, MOV and M4V stand among the photos and play in place.
- **Similar shots and comparison.** Bursts and repeated shots are joined together, `C` shows up to four of them side by side with a common zoom. Off by default, so it costs nothing until you turn it on. Shots where somebody has closed eyes can be marked as well. When there are people in them, the comparison also counts how their faces came out.
- **Removing and moving things.** Paint over a thing or click it and Blesk fills the place from its surroundings, on your Mac and without any cloud. A thing can also be moved elsewhere or duplicated. Selecting by a click needs macOS 14. For larger things you can download a better fill (217 MB, once), the [LaMa](https://github.com/advimman/lama) model that then runs without the internet.
- **Focus point.** `F` shows where the camera focused (Sony, Canon, Nikon, Fujifilm RAF) together with the sharp places.
- **Editing that can always be taken back.** Light, color, curves, crop, sharpening, noise reduction, film grain, layers with masks and retouching. `A` adjusts the light automatically, white balance can be set automatically too, one click straightens leaning buildings. Blesk can suggest a crop that keeps people whole. Blesk makes a layer for the sky, the subject, the background, or for a person or a thing you click (macOS 14). On macOS 27 other clicks add to the selection and `⌥` clicks take away from it; the system downloads a model for that when you use it for the first time. The picture itself is never rewritten, only its settings are saved: for RAW files to an XMP file next to the photo, for JPG, TIFF, DNG and PNG into the metadata of the file.
- **Colors from the camera.** One click gives a RAW the colors and light of the picture the camera made itself, your edits go on top of them. One photo or many at once.
- **Film looks.** `.cube` files put into the folder with presets, with adjustable strength. Looks made for F-Log, F-Log2 and S-Log3 recordings work on photos too.
- **Presets, versions and history.** Save a look and put it on other photos, Lightroom presets work too. One photo can have several versions, and every earlier state can be returned to.
- **Export.** One or many photos at once to JPEG, HEIC, PNG or TIFF, with a chosen size, quality, folder and watermark. The place where a photo was taken can be left out.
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

People and suggested descriptions need Xcode 27 when building, without it Blesk is built without them.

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
| `6`–`9` | Color label |
| `W` | Keywords and description |
| `C` | Compare side by side |
| `F` / `J` | Mark sharp places and the focus point / overexposure and black |
| `⌘I` | Import from a card |
| `⌘Z` | Undo |
| `⌘⌫` | Move to Trash |
| `E` | Edit |
| `A` | Automatic light while editing |
| `⇧⌘E` | Export |
| `Z` | Actual size at the place under the cursor |
| `K` | Keep zoom between photos |
| `I` | Photo details and histogram |
| `T` / `S` | Filmstrip / slideshow |

## Good to know

- Blesk connects to the internet only in three cases: once a day it looks on GitHub whether there is a newer version (can be turned off in the settings), an open map loads its pictures from Apple, and the better fill is downloaded when you ask for it. Photos never leave your Mac.
- Finding what is in the photos, people and descriptions uses only what macOS has built in, nothing is sent anywhere.
- A disk without Trash (some network disks) deletes permanently. Blesk always asks first, unless you tick “Don't ask again until I quit Blesk”. Such files can't be returned.
- Keep and reject marks are stored only in Blesk, other programs don't see them.
- Masks that Lightroom selected by AI or by color are not drawn, but they stay in the photo's settings.

## Third-party model

The better fill is not a part of the app, it is downloaded only when you ask for it: [LaMa](https://github.com/advimman/lama) by its authors, converted to Core ML by [john-rocky](https://github.com/john-rocky/CoreML-Models), under the Apache License 2.0. The download is checked against a known checksum.

## Code from others

Reading of the focus points is based on [PixelLoupe](https://github.com/twlatl/PixelLoupe) by Ted Lee, [MIT](package/licenses/PixelLoupe.txt).

## Development

```sh
cargo test --release
cargo run --release -- --bench <folder>       # speed on your own photos, only reads them
cargo run --example samples                   # makes the sample pictures again
```

All pictures in `samples` and `docs` are generated, none of them is a real photo.

## License

[MIT](LICENSE) © Michal Tamas
