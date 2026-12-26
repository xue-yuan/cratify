# Changelog

## 0.3.2

- **A shortcut for every view**, in the sidebar's order: ⌘1 Overview, ⌘2 Folders, ⌘3 Sort, ⌘4 Crates, ⌘5 Song info, ⌘6 Cleanup, ⌘7 Quality, ⌘8 Plan, ⌘9 Notes and ⌘0 the Guide. Folders and Sort no longer share ⌘2 (nor Cleanup and Quality ⌘5), and ⌘⇧] / ⌘⇧[ go through the views in the same order.
- Pages slide in from the right side when going down the sidebar and from the left when going up, also to and from Cleanup, Quality and Song info.

**Requirements**: macOS 14 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.3.1

- **Pages slide in**: switching views slides the new page in from the side of the sidebar it comes from, instead of fading.
- The sidebar shows the Cratify logo in color again (0.3.0 showed a white square), larger and with a larger name. Settings has a gear icon.
- Clearer messages when a data file was changed by another program, and the Guide uses the current names (Quantize, the sidebar).

**Requirements**: macOS 14 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.3.0

- **Smaller and lighter**: Cratify is now a single program. The Python server it ran in the background is gone, so the download is about half the size (17 MB instead of 36 MB) and the app takes 31 MB instead of 81 MB. It opens without waiting for a server to start and uses less memory, also because the Chinese system font is no longer copied into memory.
- Everything else works as before: reading the Serato library, the folder scan and quality checks, hot cues, beatgrids and tags in the music files, and Apply to Serato with its rehearsal, backups and checks. Each part was compared with the previous version on copies of the data. Updating keeps your plan, notes and settings.

**Requirements**: macOS 14 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.2.0

- **A native Mac app**: Cratify is rebuilt as a native app instead of a web page in a window, and plays songs straight through macOS's audio output: jumps and hot cues sound at once and the waveform runs smoothly. Updating keeps your plan, notes and settings.
- **A new layout**: a sidebar lists every view with its count (files to screen, songs to sort, crates, cleanup, suspect files, plan changes) and narrows to icons in a small window or when hidden. Each view's controls sit in the toolbar at the top, and notifications appear at the bottom of the view, above the player.
- **Hot cues from every page**: 1–8 set a hot cue of the song in the player at the playhead, or play from it; ⇧1–8 remove one. In Sort, pinned crates move to ⌥1–9 and suggestions to ⌥⇧1–9. Editing the same cue again keeps one change in the plan, and setting it back to what the file has leaves none.
- **The song's first beat and 8-beat numbering**: the beatgrid is numbered in units of 8 beats from the song's first beat (1; before it −1, −2, …), and the player bar shows where the song is (12.5 is beat 5 of unit 12). **Set first beat** (in the beatgrid tools, or right-click the waveform) makes the playhead the first beat; Apply writes it into the file, so Serato counts bars from there too. Settings can number bars (4 beats) instead.
- **The waveform works like Serato's**: pressing it holds the song, dragging moves it, and letting go plays on. SNAP is now called **Quantize**.
- **Long recordings** (over 20 minutes) play at once while they are read; their waveform shows for up to 90 minutes.
- The snapshot time in the sidebar shows the date.

**Requirements**: macOS 14 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check. Python is included.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.1.8

- **Smooth playback, like DJ software**: once a song has been read (in under a second), Cratify plays it the way DJ software does. Jumps (dragging or scrolling the waveform, hot cues, Q W E R, a click) are instant, and the waveform runs smoothly after them instead of stopping for a moment or jumping back. Songs longer than 15 minutes still play as before: after a jump their waveform may pause briefly, but it no longer jumps back.
- **A sharper waveform**: each hit rises at once and decays smoothly, so kicks and snares stand out as distinct shapes. The outline no longer frays, colors no longer flicker in stripes, and zooming in shows smooth curves instead of steps. A loading indicator shows while it is prepared.
- **A more polished look** in dark and light mode: softer dividers, Overview cards and folder notes tinted with their color instead of a thick bar, aligned numbers in lists, a redesigned volume slider and hot cue pads, and a consistent focus ring for keyboard navigation.
- **Clearer Chinese wording** throughout the interface and the Guide, using standard software terminology.
- Dragging the waveform: letting go no longer starts the song twice, and starting a drag no longer makes the waveform jump back by however long the mouse rested after pressing. A hot cue or Q W E R while the song is paused starts it once, from the right spot.
- Less memory: playing songs one after another, or moving quickly through a list while a song plays (holding ↓), no longer builds up memory or work. The waveform of the song you stop on appears in about a second instead of several.

**Requirements**: macOS 12 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check. Python is included.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.1.7

- **A simpler layout**:
  - Six tabs instead of ten (⌘1–⌘6): Folders and Sort are now **New music**, and Quality sits in **Cleanup** next to the library checks. While one of these two tabs is open, it shows a switch between its views; pressing its ⌘ number again switches too. Notes (⌘7) and the Guide (⌘8) are icons at the top right.
  - Explanations that sat on every page are now behind a small **i** next to what they explain.
  - Folders shows each count once.
  - The player bar keeps the pads and WAVE. SNAP and GRID moved onto the waveform (SNAP is also in a pad's right-click menu), and where previews start moved to Settings.
  - The language is in Settings only.
  - Crates has one **Crate ▾** button for the crate's actions instead of a row of buttons, and its "drop here for the top level" area shows only while a crate is dragged.
  - Plan shows one count; exporting and clearing are in its ⋯ menu.
- **Type a BPM**: in GRID, click the BPM to type the beatgrid's tempo. With one bar marker it is the song's tempo (the marker stays where it is); with several, the tempo of the stretch at the playhead or after the picked marker. It changes the beatgrid only, not the BPM Serato lists in its library.
- **Merging duplicates keeps hot cues**: the hot cues of the copies that leave go to the copy kept, into free pads, lined up on its timeline and beatgrid; cues it already has are not doubled. The duplicate rows show how many hot cues each copy has.
- **Crate paths** read "Parent › Child". Crate names can contain "/" ("Dance / Bass"), so a path joined with " / " could not be told apart from deeper crates. Typing "Parent / Name" to create a crate still works.
- **The Mac menu bar follows the language** when it is switched, without reopening the app.
- The waveform: dragging the whole-song strip, or scrolling the zoomed view sideways, no longer stutters while the song plays: the song moves silently and plays on when let go. Space (or ▶) meanwhile stops it instead of letting it play on.
- Fixed: the first ◀ ▶ (or typed tempo) on a beatgrid did nothing when the plan was empty.
- Quitting Cratify while Apply is writing to Serato no longer cuts it off: the app waits for the apply to finish (the two databases must be committed together) before it stops. Restoring a backup cannot run during an apply either.
- A change made right before the page reloads (switching the language, say) is no longer lost.
- Files moved to the Trash from an external drive can be put back too (they go to the drive's own Trash).

**Requirements**: macOS 12 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check. Python is included.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.1.6

- **Hot cues**: while a Serato song previews, the player bar shows its eight hot cues as pads and marks them on the progress bar. Press an empty pad (or ⌥1–⌥8) to set a cue where the song is, a set pad to play from it, ⇧-click (or ⌥⇧1–8) to remove it; right-click for its name, color and "Move here". With SNAP on, new cues go on the nearest beat of Serato's beatgrid. Apply to Serato writes them into the music files, where Serato keeps them, with the same backup and read-back as tags; a cue changed in Serato meanwhile is not overwritten.
- **Waveform**: above the player bar, the song in the player as a waveform like Serato's: the whole song (click or drag to jump) and a zoomed view that scrolls past the playhead, bass red, mids green, highs blue, with Serato's beatgrid (beats, bars, bar numbers) and the hot cues. Drag or scroll sideways to move, scroll up and down or pinch to zoom, click a cue flag to play from it, right-click to set a cue on the spot. The WAVE button hides it. Decoded in the page, so no ffmpeg is needed.
- **Beatgrid**: GRID above the waveform moves a song's beatgrid, 1 ms at a time (10 ms with ⇧, or ⌥← ⌥→), or so that a bar starts at the playhead (with SNAP, on the nearest beat: only the bar count changes). The tempo stays the same. For songs whose tempo changes, **bar markers** as in Serato's beatgrid editor: + Marker adds one at the nearest bar start, and dragging its handle at the bottom of the waveform (or ◀ ▶, or "Marker to playhead") moves it, making the stretches on either side faster or slower; markers can be removed again. Apply writes it into the music file, where Serato keeps it, with the same backup and read-back as cues; a grid locked or changed in Serato meanwhile is not touched.
- Hot cues and the beatgrid line up with what Serato plays, also on MP3s with a gapless header, which Serato plays about 38 ms later than macOS does: Cratify converts between the two, so a cue set by ear lands where you heard it.
- M4A files whose tag area is too small for an edit are now written again with more room (as Serato does) instead of being skipped; the audio is moved, not changed.

**Requirements**: macOS 12 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check. Python is included.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.1.5

- **Settings** (⌘, or the gear at the top right; Cratify › Settings… in the menu bar): which ffmpeg is used, the music folders and the language in one place. An ffmpeg that Cratify does not find on its own can be chosen there. An ffmpeg chosen or installed while Cratify is open is used at once, without reopening the app.
- **Quality without ffmpeg**: the view is dimmed and says how to install ffmpeg or where to choose it. Results of earlier checks are no longer shown as Suspect marks while ffmpeg is missing.
- ⌘⇧] and ⌘⇧[ switch to the next and previous tab (also in the View menu).
- The keyboard shortcuts, Settings and spectrum dialogs scroll when they are taller than the window instead of being cut off.
- Spectrum buttons no longer appear for a moment before Cratify knows whether ffmpeg is installed.

**Requirements**: macOS 12 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check. Python is included.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

## 0.1.4

- **Song info**: a new view (⌘9) with every song's genre, comment and color. Type on a selected song to edit it (genres already in the library are suggested; Enter saves and goes to the next song, Tab switches column), or select many songs and edit them all at once. The edit window (⌘I) can also add to, search and replace, or clear comments. Genres can be renamed or merged everywhere, spellings of the same genre unified ("K-Pop" / "k-pop"), and comments that are web addresses (download sites, Spotify links) cleared in one step. "One crate…" limits the list to a crate.
- **Song colors**: give songs one of Serato's track colors with a palette in Song info, `C` in Sort and Crates, the edit window, or by dragging songs onto a color. Colored songs show a stripe in Sort and Crates, as in Serato, and lists Serato shows sorted by color keep the right order.
- **Written into the music files**: Serato reads a song's genre, comment and color from its file whenever it loads the song on a deck, so Apply to Serato writes them into the file as well (MP3, WAV, AIFF, M4A), the way Serato's own edits do. Only these tags change, never the audio. Each file is cloned into the apply's backup first (an APFS clone takes no extra space) and read back after writing; "Restore the backup from before the last apply" puts the files back too. Files that cannot be written safely (FLAC, no tag, too little room) are left as they are and listed after the apply. If a song was edited in Serato after the edit was made in Cratify, Apply refuses instead of overwriting it.
- `G` in Sort and Crates edits the genre and comment of the selected songs, `C` their color. Sort's song details show the comment and the color.
- Songs on other drives (/Volumes) are no longer offered for adding to Serato or relocating, which used to make the whole apply fail.
- Missing files: when two missing records find the same file, "apply all" points the first at it and merges the others into it.
- Duplicates: "merge and trash" no longer trashes the other copies when the kept record's file is missing.
- Apply reports database errors (for example when Serato starts during the apply) instead of not answering.
- A dialog closed with Enter no longer passes that Enter on to the view behind it.
- The Guide moved to ⌘0.

**Requirements**: macOS 12 or later on Apple silicon and Serato DJ Pro 4.0 (database version 202); optionally ffmpeg for the transcode check. Python is included.

**Not signed by Apple yet**: macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` in Terminal.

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
