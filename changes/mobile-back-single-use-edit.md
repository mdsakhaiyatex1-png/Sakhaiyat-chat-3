# Mobile: back button, single-use tools, cut, no stray paste

Four things the phone build ran into:

- **System back.** `MainActivity.onBackPressed` now asks the Rust side
  (`nativeBackPressed`) before falling through to the default. The frame that
  sees the press closes the top of the stack the way the header's ✕ does —
  Settings, Alerts, the financials sheet — and with none of those open sends
  Escape to the charts, so a menu, a draft or a tool in hand lets go. With
  nothing to go back to the press exits the app, as it always did.
- **Single-use drawing tools.** `DrawingPrefs::keep_drawing` now defaults to
  off: a tool puts itself down after the drawing it made, and the next drawing
  needs the tool picked up again (the strip's own toggle still flips it back).
- **Cut and Copy in the editor.** The Edit menu's Cut and Copy ran through
  `ViewportCommand::RequestCut`, whose platform round trip does not reach this
  field everywhere the app runs. They now take the selection out of the text
  (or leave it, for Copy) and put it on the clipboard directly; Paste reads the
  clipboard directly on Android and falls back to the viewport request
  elsewhere.
- **No stray Paste pill.** The floating Paste chip sat a thumb's width above
  the keyboard and fired on the taps meant for the field under it — the
  "everything gets pasted on its own" reports. It is gone; paste is the
  keyboard's own clipboard suggestion or Edit → Paste. A field that takes the
  focus also resyncs the keyboard's buffer, so the previous field's text is
  never committed into it.
