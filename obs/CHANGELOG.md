# Changelog

## 2.0.0

- A Stream Deck contract plugin (keys and dials) built on nervedeck-sdk: runs in NerveDeck and Stream Deck.
- The connection is set up in the action settings; no separate setup program.

## 1.5.0

- Dial counterpart for each slider (for hardware dials: turn left / right changes the value by the step).

## 1.4.0

- Split Recording: splits the running recording into a new file (`SplitRecordFile`; OBS 30.2 or
  newer with Automatic File Splitting on, otherwise a clear error).
- Set Text: sets a text source's text (`SetInputSettings`), placeholders expanded; the source
  picker lists GDI+ and FreeType 2 text sources.
- Stream / Record Time: a key showing the stream or recording timecode, updated every second.
