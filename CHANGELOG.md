# Changelog

## Unreleased

- **Song info**: a new view for the genre and comment of every song. Type on a selected song to edit it (genres already in the library are suggested), or select many songs and edit them all at once. The edit window (⌘I) also adds to, searches and replaces, or clears comments. Genres can be renamed or merged everywhere, spellings of the same genre unified ("K-Pop" / "k-pop"), and comments that are web addresses cleared in one step. Apply to Serato writes the edits to Serato's library database (not to the music files) and refuses an edit if the song was changed in Serato meanwhile.
- `G` in Sort and Crates edits the genre and comment of the selected songs; Sort's song details show the comment.
- **Genres, comments and colors are written into the music files** as well (MP3, WAV, AIFF, M4A), because Serato reads them from the file whenever it loads a song on a deck and would otherwise undo the edit. Only these tags change, never the audio. Each file is cloned into the apply's backup first and read back after writing; restoring that backup restores the files. Files that cannot be written safely are left as they are and listed.
- **Song colors**: give songs one of Serato's track colors, one at a time or many at once: a palette in Song info (Enter in the Color column, or a click on a song's color dot), `C` in Sort and Crates, the edit window, or dragging songs onto a color. Song info lists how many songs have each color. Colored songs show a stripe in Sort and Crates. Apply writes the color to Serato's library and updates the order of lists Serato shows sorted by color.
- A dialog closed with Enter no longer passes that Enter on to the view behind it.
- Guide moved to ⌘0; Song info is ⌘9.

## 0.1.2

- The plan names crates as they were at each step: a song added before a rename shows the old name, and a moved crate shows where it was.
- Apply to Serato first checks that the plan was not changed in another window; if it was, it asks to reload the page.
- Marks kept in the page's storage by both the Mac app and the browser version are now merged into `marks.json`; before, only the first one opened was kept.
- Apply to Serato compares crate names as the plan preview does: Unicode-equivalent forms and full-width letters count as the same name.
- The website moved to https://xueyuan.dev/cratify/.

**Requirements**: macOS 12 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check. Python is included.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.1.1

- The app includes its own Python: uv no longer needs to be installed.
- Changes saved in another window (or in the browser version) are no longer overwritten: the page asks to be reloaded first.
- Files marked genuine, duplicate groups marked as not duplicates and pinned crates are kept in the data folder (`marks.json`) instead of the page's storage, so they are the same in the Mac app and the browser version. Existing marks move over on first start.
- The plan follows the interface language and current crate names; plans from earlier versions still read. Crates pinned before Apply keep their pin afterwards.
- Apply to Serato now refuses to merge a crate into itself, refuses empty names, and compares crate names ignoring letter case in any alphabet, as the plan preview does.
- Before a language is chosen, the Mac app's menus and startup messages follow the Mac's language, as the page does.
- Interface text, the Guide and the README rewritten in a more formal, concise style in both English and Traditional Chinese. "Sounds fine" in Quality is now "Mark as genuine".

**Requirements**: macOS 12 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check. Python is included.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.1.0

The first public version of Cratify, a Mac app for organising a Serato DJ 4 library.

- **Folders**: shows which songs in the music folders are sorted into crates, unsorted, not in Serato yet, copies or missing. Screen new music with the keyboard and move rejected files to the Trash (restorable).
- **Sort**: sort unsorted songs into crates, with suggested crates and pinned crates on number keys.
- **Cleanup**: relocate or merge missing files, merge duplicates, remove empty crates.
- **Quality**: the actual audio format of every file, and an optional transcode check (fake 320k or fake lossless; requires ffmpeg).
- **Crates**: rename, move, reorder, merge and delete crates.
- **Add songs to Serato** from Folders, the same way Serato's own import does.
- **Notes** about songs, with #tags and Markdown export.
- **Plan and Apply**: every change is added to a plan first. "Apply to Serato" writes it with Serato closed, after testing on a copy and backing up the database, and verifies the result.
- English and Traditional Chinese.

**Requirements**: macOS 12 or later on Apple silicon, Serato DJ Pro 4.0 (database version 202), [uv](https://docs.astral.sh/uv/) with Python 3.12 or later, and optionally ffmpeg. See "Install" in the README.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

Cratify is not affiliated with Serato. It writes to Serato's library database and backs it up before every write; use it at your own risk.
