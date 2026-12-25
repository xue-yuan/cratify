# Cratify

Cratify is a Mac app for organising a Serato DJ 4 library. It shows which music folders are sorted into crates, screens new music, sorts songs into crates, cleans up missing files and duplicates, restructures the crate tree, and writes the result back to Serato in one verified step.

The interface is available in English and Traditional Chinese.

Website: https://xueyuan.dev/cratify/ · Download: [GitHub Releases](https://github.com/xue-yuan/cratify/releases/latest)

Cratify is an independent project and is not affiliated with Serato. It writes to Serato DJ's library database; read the [Disclaimer](#disclaimer) before using it.

## Install

Requirements:

- macOS 14 or later. Release builds are for Apple silicon.
- Serato DJ Pro 4.0. "Apply to Serato" writes only to the database version Cratify has been verified with (version 202) and refuses other versions.
- Optional: ffmpeg, for the transcode check in Quality (`brew install ffmpeg`). Cratify finds Homebrew's ffmpeg on its own; one installed elsewhere can be chosen in Settings (⌘,).

Steps:

1. Download `Cratify-<version>-mac-arm64.zip` from GitHub Releases, unzip it and move `Cratify.app` to Applications.
2. The app is not signed by Apple yet, so macOS blocks the first launch. Open System Settings → Privacy & Security and press "Open Anyway" next to Cratify, or run `xattr -dr com.apple.quarantine /Applications/Cratify.app` once in Terminal.
3. On first launch, Cratify asks which folders contain DJ music (see [Music folders](#music-folders)).

Serato DJ can stay open while Cratify is in use. Quit it only before "Apply to Serato".

## Watching Serato

While Cratify is open, it checks every few seconds whether Serato DJ is running and whether the library has changed since the last snapshot, without opening Serato's files. After a change, the snapshot is reloaded once the database has been idle for 2 seconds (15 seconds while Serato is running, so a set is not interrupted). When Serato DJ quits and the plan has changes that can be applied, Cratify offers to apply them.

## Music folders

Folders scans the music folders, and the search for missing files covers them and `~/Music`. On first launch, Cratify suggests folders based on where the songs in the Serato library are (in each area, such as `~/Music` or a drive under `/Volumes`, the deepest folder that holds 80% of its songs) and asks for confirmation. To change them later, use "Music folders" at the top right of Folders. Folders on disconnected drives are marked as not found and skipped.

## Language

Until a language is chosen, the interface follows the Mac: Traditional Chinese when Chinese is the first language in System Settings → General → Language & Region, English otherwise. Settings (⌘, or the gear at the bottom of the sidebar) switches languages. The choice is remembered and also applies to the Mac app's menu bar, at once, and its messages.

## Views

The sidebar lists every view, grouped as New music, Library and Serato, with a count beside each (files left to screen, songs left to sort, crates, cleanup items, suspect files, pending changes). In a small window, or when hidden with the button at the left of the toolbar, it narrows to icons. Each view's controls sit in the toolbar at the top of the window. ⌘1–⌘8 open Overview, New music, Crates, Song info, Cleanup, Plan, Notes and the Guide; New music and Cleanup hold two views each, and pressing their ⌘ number again switches between them. Notes, the Guide and Settings are at the bottom of the sidebar.

| Group | View | Purpose |
|---|---|---|
| | Overview | Start page: songs left to sort, files left to screen per folder, pending changes (with Apply when Serato is closed), and library health (missing files, duplicates, empty crates, low quality, suspected transcodes). Each card opens the corresponding view |
| New music | Folders | Scans the music folders and labels each song as sorted, unsorted, not imported, copy, rejected or missing. Shows progress per folder and the actual audio format, and supports screening, adding songs to Serato and opening folders in Finder |
| | Sort | Sorts unsorted songs from a crate under Inbox, a folder, songs in no crate, or recently added songs. Keys ⌥1–⌥9 add to pinned crates, ⌥⇧+number adds to a suggested crate, `/` searches or creates a crate, `X` rejects |
| Library | Crates | Edits the crate tree: drag to move or reorder (⌥↑ ⌥↓ and the right-click menu also reorder), and the crate's menu (right-click, or the Crate button above its songs) renames, merges, deletes and marks crates as unsorted; add or move selected songs |
| | Song info | Genre, comment and color of every song: edit them one by one or many at once, rename or merge a genre everywhere, unify spellings of the same genre, and clear comments left by download sites |
| | Cleanup | Missing files (relocate, or merge into the record that already points to the moved file), duplicates (keep one copy; the others' crates and hot cues move to it), empty crates |
| | Quality | Runs the transcode check and lists suspect files for listening, spectrum review, marking as genuine or rejecting (see [Audio quality](#audio-quality)) |
| Serato | Plan | All pending changes, undo, Apply to Serato; export and clearing are in its ⋯ menu |
| (bottom) | Notes | Notes about songs and songs to find, optionally linked to a library song, with #tags, search and Markdown export |
| (bottom) | Guide | Usage instructions and the suggested workflow, in the interface language |

Some explanations are behind a small **i** next to what they explain. Press `?` for the full list of keyboard shortcuts.

### Unsorted crates and Inbox

A song counts as sorted when it is in at least one crate that is not marked unsorted. Unsorted crates are:

- `Inbox` and all crates under it
- top-level crates named TBD, Temp or Inbox
- crates created by dragging a whole folder into Serato (same name as the folder, holding at least 60% of its songs)
- crates marked manually

The unsorted-crate editor, available from Folders and Crates, adds or removes unsorted crates, creates crates under Inbox, and consolidates everything unsorted into Inbox. Each crate in Crates also has an "unsorted" checkbox.

These defaults assume one workflow: new music goes into crates under `Inbox` (for example "Inbox › 2026-12 Beatport", or a folder dragged into Serato) and is then sorted into genre or set crates. "Consolidate into Inbox…" moves every unsorted crate under `Inbox` and collects songs in the music folders that are in no crate into "Inbox › Unsorted songs" (named in the interface language; an existing crate in either language is reused). For other workflows, mark or unmark crates as unsorted instead. Nothing is moved unless "Consolidate into Inbox…" is used, and every change goes through the plan.

Crates named by a BPM range (for example "Open Format › 120-129 › All") are recognised: Sort suggests the range that matches the song's BPM.

### Screening and the Trash

In Folders, select a song and screen with the keyboard:

- `↑` `↓`: previous / next song
- Space: play
- `Q` `W` `E` `R`: jump to 0 / 25 / 50 / 75%
- `X`: reject
- `V`: keep

Rejected songs are handled according to whether they are in Serato:

- **Files Serato does not use** can be moved to the macOS Trash after a confirmation list. Cratify takes a fresh Serato snapshot first and refuses any file Serato uses. Each move is logged with the original path and size, so Cratify can restore the file until the Trash is emptied. Finder's "Put Back" may not recognise these items.
- **Songs in Serato** are added to the plan. Applying the plan removes them from Serato and then moves their files to the Trash, with the same check and log. `⇧X` in Sort removes a song from the library but keeps the file (samples, demo tracks).

### Audio quality

Serato stores only the file extension, which does not distinguish AAC from lossless ALAC, and leaves many bit rates empty. Cratify reads the actual format from each file's header.

- **Labels**: `AAC 256`, `MP3 320`, `WAV 24-bit`, `ALAC`. Lossless formats are shown in green.
- **Low quality** (red): MP3 below 256k, AAC below 192k, or a sample rate below 44.1 kHz. AAC 256 is roughly equivalent to MP3 320 and is not flagged.
- **Unreadable**: files macOS cannot open are flagged separately.
- **Suspect** (orange; requires ffmpeg): transcodes, such as an MP3 320 made from a 128k file or a WAV made from an MP3. See below.
- **Duplicates**: the same information decides which copy to keep.

#### Transcode check

Encoders remove the highest frequencies (about 16.5 kHz at 128k, 19 kHz at 192k, 20 kHz at 320k; lossless reaches 22 kHz), and conversion cannot restore them. Cratify measures three 10-second excerpts of each file with ffmpeg and flags a sharp cut-off well below what the format can carry: 19 kHz or lower for MP3 320 / AAC 256, below 17.3 kHz for 192k, and 20.6 kHz or lower for lossless.

- **When it runs**: only when started from Quality, to save power. It runs at background priority with 1, 3 or 6 files at a time, and can be stopped.
- **Caching**: results are saved, so each run checks only new or changed files. Serato writes analysis and cue points into music files, which changes the files but not the audio; a file whose audio is unchanged keeps its result.
- **Review**: Quality lists the suspect files. Keys: `↑` `↓`, Space, `Enter` for the spectrum, `F` to mark as genuine and move to the next file, `X` to reject. Right-click → Spectrum is available in every view.

The result is an estimate. Songs mastered with little high-frequency content can be flagged too; mark them as genuine.

### Adding songs to Serato

In Folders, songs that are not in Serato can be added with the button in a folder's screening note, or with right-click → "Add to Serato…". The songs can go into a new crate "Inbox › folder name" (the same result as dragging the folder into Serato), another crate, or the library only. Songs that appear to be in Serato already (same artist and title) are skipped unless that option is cleared. The songs are added to the plan and written when it is applied.

Applying adds the songs the same way Serato's own import does. Serato allows only one song per file, so a song cannot be added twice, including by dragging it into Serato later.

Afterwards, select the songs in Serato DJ (for example through their crate) and choose "Analyze Files". Serato then reads the remaining tags (artist, album, key and so on) and detects BPM, beatgrid and waveform. This was verified on a real library: the song appears in its crate and in All, search finds it, it plays, and Serato read its tags and BPM when it was loaded on a deck.

### Notes

Notes hold comments about songs ("good opener", "mix out at the second drop") and songs to find (heard in a set, to buy). They are kept only in Cratify and are never written to Serato.

- **Writing**: type in the box at the top and press ⌘↵. `N` focuses the box, `/` searches.
- **Linking a song**: "Link a song…" searches the library (an empty search shows the playing song and the newest songs), or one click links the song that is playing. A note stores the song's Serato ID and file path, plus title and artist for display if the song later leaves the library.
- **From other views**: right-click a song in Sort, Crates, Folders or Quality → "Add a note…", or press `M` in Sort. Sort shows the selected song's newest notes in its detail panel, and songs with notes show 📝 before their title in those lists.
- **Files not imported yet**: a note about a file in Folders is linked by path and attaches to the song once the file is imported in Serato.
- **Songs to find**: an unlinked note such as "Artist - Title" can be linked later; the search starts with the note's first line.
- **#tags** (`#opener`, `#開場`) appear as filters above the list. Deleting a note can be undone, and Export downloads all notes as Markdown.

If the notes file cannot be read, saving is disabled so it is not overwritten.

### Genre, comment and color

Song info lists every song in the library with its color, genre and comment. On the left are all genres (or, switched over, all comments) with the number of songs that have each, plus songs with none, songs changed in the plan, and comments that are web addresses. Click one to list those songs. "One crate…" limits the list and the counts to a crate and the crates under it.

- **Typing**: select a song and type. The text goes into the active column (genre or comment, chosen at the top left). Genres already in the library are suggested as you type; Enter takes the highlighted one. Enter saves and selects the next song, Tab moves to the other column, Esc cancels.
- **Many songs at once**: select several songs (⇧-click, ⌘-click, ⇧↑ ⇧↓, ⌘A) and type, or press Enter: all of them get the value. Delete clears the active column of the selected songs. Dragging songs onto a genre on the left gives them that genre.
- **Edit window** (⌘I, or "More…"): genre and comment together. The comment can be set, added at the start or end, searched and replaced (letter case ignored unless "Match case" is on), or cleared. A preview lists the songs that change. With several songs, a field left alone keeps each song's own value.
- **Renaming a genre everywhere**: double-click a genre on the left (or right-click → Rename). Typing an existing genre merges the two.
- **Similar spellings…** finds genres that differ only in letter case, spaces or punctuation ("Hip-Hop" and "hip hop", "K-Pop" and "k-pop") and unifies each group to the spelling chosen (by default the most used, preferring Title Case).
- **Web addresses**: comments that contain a link (download sites, Spotify links) are listed together and can be cleared in one step.
- **Other views**: press `G` in Sort, or on selected songs in Crates, to open the edit window; in Sort's song details a click on the genre or comment does the same.
- **Colors**: the colors of Serato's track color picker (18 colors and grey), shown as in the picker. In Song info, switch the left side to Color to see how many songs have each color and to drag songs onto one. Select songs and press Enter in the Color column, click a song's color dot, or press `C` in Sort and Crates: a palette opens (arrow keys and Enter, or a click). Delete removes the color. The edit window has a color row too. In Sort and Crates, colored songs show a stripe in their color, as in Serato.

Edits go into the plan and are written by Apply to Serato: into Serato's library database, and into the music files themselves. Serato reads a song's genre, comment and color from its file whenever it loads the song on a deck and replaces what its library has (checked on a real library), so an edit kept only in the database would be undone. Apply therefore writes them into the file as Serato's own edits do: genre and comment in the file's tags (ID3 for MP3, WAV and AIFF; the iTunes-style tags of M4A), and the color in Serato's own data inside the file. Only these fields change; the audio is not touched. Each file is first cloned into the backup of that apply (an APFS clone takes no extra space), written, and read back; a file that does not read back as written is put back from its clone, and if the database write fails, every written file is put back. "Restore the backup from before the last apply" restores those files too. An M4A file whose tag area has too little room is written again with more room, as Serato does: the audio data moves, and the file's table of where the audio is moves with it. Files that cannot be written safely (FLAC, a file without a tag, a WAV or AIFF whose tag chunk is full, an unknown tag layout) are left as they are and listed after the apply: Serato may change those songs back when it loads them. A file Serato has not analysed yet has no Serato data, so its color stays in the library only until it is analysed and colored again.

For lists that Serato shows sorted by color, Apply also updates Serato's cached sort order, so a recolored song appears in its new place. Each edit remembers the value Serato had; if Serato's value is different by the time of applying (the song was edited in Serato meanwhile), nothing is written and the plan reports it.

### Hot cues

While a Serato song is previewing, the player bar shows its eight hot cues as pads, and the progress bar marks where they are. Above the player bar, a waveform shows the whole song and a zoomed view that scrolls past the playhead, colored like Serato's (bass red, mids green, highs blue), with the song's beatgrid, its numbering (see [Beatgrid](#beatgrid)) and cues. As in Serato, pressing the zoomed view holds the song, dragging moves it and letting go plays on; scroll sideways to move, scroll up and down (or + −) to zoom, right-click to set a cue on the spot. The WAVE button hides it. Cratify decodes the song with macOS's own decoder, so the waveform needs no ffmpeg. On any page, `1`–`8` set a cue where the song is (or play from it once set) and `⇧1`–`⇧8` remove one; pressing a pad does the same as its number. Right-click a pad or a mark to name the cue, change its color (Serato's 18 hot cue colors), move it to where the song is now or remove it. A new cue gets Serato's default color for its pad. Editing the same cue again keeps one change in the plan, and setting it back to what the file has leaves none.

With **QUANTIZE** on (the default; at the waveform's top right, or in a pad's right-click menu while the waveform is hidden), a new cue goes on the nearest beat of the song's Serato beatgrid, like Serato's Quantize. A song has a beatgrid once Serato has analysed it; without one, the cue goes exactly where the preview is.

Serato plays an MP3 that starts with a gapless (Xing / Info) header, as LAME and ffmpeg write, about 38 ms later than macOS's decoder does: measured on a real library, Serato's beatgrid sits that much behind the first sound of such songs and not of others, and DJs moving cues out of Serato report the same. Cratify converts between the two timelines, so the waveform's beats, the cue marks and a cue set by ear line up with Serato. M4A files measured the same in both.

Serato keeps hot cues only in the music file (its database has no place for them) and reads them whenever it loads the song, so Apply writes cue edits into the file, in Serato's own data there (and in the older copy of the first five cues that some files carry, which Serato keeps in step). A file Serato has never written cues into gets the same data Serato starts with. Files are backed up and read back as described above. Each edit remembers what the file had in that cue; if the cue was changed in Serato before applying, the file's cues are left alone (its other edits are still written), the song is listed after the apply, and the cue edits stay in the plan. Edits not yet applied show with a dashed outline.

Merging duplicates in Cleanup carries the hot cues of the copies that leave over to the copy kept: each goes into its own pad if that is free, else the first free one; a cue the kept copy already has (within 30 ms) is not doubled, and one with no free pad left is not moved (the merge says how many). Copies are lined up by Serato's timeline (the 38 ms above) and, when both have a beatgrid with the same tempo, by their beats, so a few ms of encoder delay between two files do not move the cues off the beat. The rows show how many hot cues each copy has, to help choose which to keep.

### Beatgrid

The waveform numbers the beatgrid in units of 8 beats from the song's first beat, which is the grid's first marker: 1, 2, 3 … from there and −1, −2 … before it. The first beat is marked with a white 1, and the player bar shows where the song is (12.5 is beat 5 of unit 12). Settings can number bars (4 beats) instead.

**GRID** at the waveform's top right opens tools for moving the song's beatgrid: `◀` `▶` move the whole grid 1 ms at a time (10 ms with ⇧; `⌥←` `⌥→` on the keyboard), and **Set first beat** makes the playhead the song's first beat. With QUANTIZE on, the nearest beat becomes the first beat, so the beats stay where they are and only the count starts there; with QUANTIZE off, the grid moves so that the first beat is exactly at the playhead. The waveform's right-click menu has the same item. Serato counts bars from the first marker too, so once applied its bars start there as well. Moving the whole grid never changes its tempo, so the BPM Serato lists stays right; Set first beat needs a grid with one marker.

For songs whose tempo drifts or changes, a grid can have several **bar markers**, as in Serato's beatgrid editor: each marker starts a bar, and the beats between two markers are spread evenly. **+ Marker** (or the waveform's right-click menu) adds one at the bar start nearest the playhead, which leaves every beat where it is. While GRID is on, markers are drawn as strong lines with numbered handles at the bottom of the waveform. Drag a handle to move its marker, or click it to pick the marker and then use `◀` `▶` or **Marker to playhead**; `‹` `›` step from marker to marker. The beats between markers stay, so moving one makes the stretch on one side faster and on the other slower (the tools show both tempos); after the last marker the tempo stays. **Remove marker** removes the picked marker and leaves its neighbours where they are. Serato's database keeps the song's BPM as it was, as Serato does when it edits a grid with markers.

To set a tempo directly, click the BPM in the tools and type it (Enter sets it, Esc does not). With one marker it becomes the song's tempo and the marker stays where it is. With several markers it is the tempo of the stretch at the playhead (or after the picked marker): the last stretch simply takes it; for a stretch in between, the next marker moves and the stretch after it gets faster or slower, while every later marker stays. A typed BPM changes the beatgrid only: the BPM column in Serato's library keeps its number.

A beat line belongs where the kick starts to rise, not on the brightest part of the waveform (the kick at its loudest, 10 to 20 ms later); Serato places its own grids that way, so most songs need no change.

Like hot cues, the beatgrid lives only in the music file (Serato's database keeps the BPM and whether the grid is locked), so Apply writes it there, backed up and read back the same way. A grid moved in Cratify is drawn amber until it is applied. Hot cues already set do not move with the grid. A grid locked in Serato cannot be moved, and a grid changed in Serato before applying is left alone in the same way as a cue.

## Apply to Serato

"Apply to Serato" in Plan writes the pending changes into Serato DJ 4's database:

1. It checks that Serato DJ is not running (by executable name) and that no process has the databases open.
2. It applies the whole plan to a private copy of the databases. Any error stops the process before Serato is touched.
3. It backs up `master.sqlite` and `root.sqlite` to a timestamped folder in `~/Cratify Backups/`, together with clones of the music files whose genre, comment, color, hot cues or beatgrid it writes (see [Genre, comment and color](#genre-comment-and-color), [Hot cues](#hot-cues) and [Beatgrid](#beatgrid)); then it writes those files and reads them back.
4. It writes both databases in one transaction. Before committing, it verifies:
   - integrity and foreign keys
   - that master and root mirror each other
   - that every crate holds exactly the expected songs
   - that edited genres and comments are the same in both files, and nothing else about those songs changed
   - that recolored songs have their color in both files and in Serato's lists sorted by color

   If any check fails, nothing is written.

If crates were changed in Serato after the last snapshot, the result does not match the expectation and the apply is refused. Reload the snapshot and apply again.

If something looks wrong afterwards, quit Serato and use "Restore the backup from before the last apply" in Plan.

Supported actions:

- create, rename, move, delete and merge crates
- reorder crates within a level. New crates are placed at the end of their level
- add songs to crates and remove them from crates
- point a song to a new file location
- add songs from disk to the library, optionally into a crate (see [Adding songs to Serato](#adding-songs-to-serato))
- remove songs from the library, as Serato's ⌘⌫ does: crate memberships are removed and play history is kept. Files of rejected songs are moved to the Trash only after the database write is committed
- set the genre, comment and color of songs (see [Genre, comment and color](#genre-comment-and-color))
- set, move, name, recolor and remove hot cues, and move beatgrids, in the music files (see [Hot cues](#hot-cues) and [Beatgrid](#beatgrid))

## Safety

- Serato DJ 4 keeps its library in `~/Library/Application Support/Serato/Library/`: `master.sqlite`, plus `root.sqlite` for the local drive. Serato 4 no longer reads the legacy `~/Music/_Serato_` files.
- **Reading**: Cratify never opens Serato's live files. It copies them, checks that nothing changed during the copy, and works on that copy. This is safe while Serato is running.
- **Writing**: Serato's database is written only by "Apply to Serato" (Serato closed; tested on a copy, backed up and verified). Music files are changed only to write the genres, comments and colors edited in Song info and the hot cues and beatgrids set in the player, by the same Apply, after cloning each file into its backup.
- **Network**: Cratify accepts connections only from this Mac.
- **Your data**: the plan, screening marks, notes, settings and caches are kept in `~/Library/Application Support/Cratify/`, and the backups made before each apply in `~/Cratify Backups/`.

## Disclaimer

Cratify is an independent project. It is not made by, affiliated with or endorsed by Serato, and it does not use Serato's logos. Serato and Serato DJ are trademarks of their owner.

Serato DJ's library database is private and undocumented. Cratify's knowledge of it comes from comparing the database before and after Serato's own actions. Cratify writes to it only through "Apply to Serato", with Serato closed, after testing the changes on a copy and backing the database up to `~/Cratify Backups/`. It verifies the result before committing and refuses database versions it has not been verified with. A Serato update or an untested library may still behave differently. Keep separate backups and use Cratify at your own risk. The software is provided as is, without warranty (see [License](#license)).

## Limitations

- Folders scans only the music folders; the search for missing files covers them and `~/Music`. Folders in `~/Downloads`, `~/Documents` or `~/Desktop` trigger a macOS permission prompt on the first scan.
- Songs added by Cratify are not analysed. Select them in Serato and choose "Analyze Files"; loading a song on a deck also analyses it.
- Genres, comments, colors and hot cues are written into MP3, WAV, AIFF and M4A files. FLAC files and files without a tag keep their old values in the file, which Serato may bring back when it loads them.
- Hot cues are edited one song at a time while it previews; loops and Flips are kept as they are but cannot be edited.
- A typed BPM changes the beatgrid, not the BPM Serato lists in its library.
- Only the local Serato Library is supported; streaming playlists are not shown.

## License

[MIT](LICENSE). Cratify may be used, copied, modified and distributed, including commercially, provided the copyright and license notice are retained. It is provided without warranty.
