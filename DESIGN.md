---
version: alpha
name: OwnSSH
description: SSH and SFTP for people who run their own servers. Exact, dense, calm.
colors:
  primary: "#5CC8BE"
  on-primary: "#0D1F1D"
  primary-light: "#9AE3DB"
  background: "#141415"
  background-edge: "#0F0F10"
  background-terminal: "#0C0C0D"
  floating: "#1B1B1D"
  raised: "#252527"
  raised-high: "#303033"
  hairline: "#29292B"
  text: "#EDEDED"
  text-secondary: "#AEAEB3"
  text-muted: "#8C8C92"
  success: "#9BC26B"
  error: "#E87171"
  warning: "#D9AB57"
typography:
  body:
    fontFamily: Segoe UI
    fontSize: 13px
    fontWeight: 400
  meta:
    fontFamily: Segoe UI
    fontSize: 12px
    fontWeight: 400
  title:
    fontFamily: Segoe UI
    fontSize: 16px
    fontWeight: 400
  figures:
    fontFamily: Cascadia Mono
    fontSize: 12px
    fontWeight: 400
  code:
    fontFamily: Cascadia Mono
    fontSize: 40px
    fontWeight: 400
rounded:
  small: 4px
  control: 6px
  card: 10px
  window: 12px
spacing:
  xs: 4px
  sm: 8px
  md: 12px
  lg: 16px
  xl: 20px
components:
  button:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.text}"
    typography: "{typography.body}"
    rounded: "{rounded.control}"
    height: 28px
  button-hover:
    backgroundColor: "{colors.raised-high}"
    textColor: "{colors.text}"
  button-primary:
    backgroundColor: "{colors.text}"
    textColor: "{colors.background}"
    rounded: "{rounded.control}"
    height: 28px
  button-danger:
    backgroundColor: "{colors.error}"
    textColor: "{colors.background}"
    rounded: "{rounded.control}"
    height: 28px
  field:
    backgroundColor: "{colors.background-edge}"
    textColor: "{colors.text}"
    rounded: "{rounded.control}"
    height: 28px
  server-row:
    backgroundColor: "{colors.background-edge}"
    textColor: "{colors.text}"
    rounded: "{rounded.control}"
    height: 44px
  server-row-current:
    backgroundColor: "{colors.raised}"
    textColor: "{colors.text}"
  tab:
    backgroundColor: "{colors.background}"
    textColor: "{colors.text}"
    height: 36px
  file-row:
    backgroundColor: "{colors.background}"
    textColor: "{colors.text}"
    height: 28px
  dialog:
    backgroundColor: "{colors.floating}"
    textColor: "{colors.text-secondary}"
    rounded: "{rounded.window}"
    padding: 20px
  transfer-card:
    backgroundColor: "{colors.floating}"
    textColor: "{colors.text}"
    rounded: "{rounded.card}"
    padding: 16px
  progress:
    backgroundColor: "{colors.primary}"
    height: 4px
  app-mark:
    backgroundColor: "{colors.primary}"
    textColor: "{colors.on-primary}"
    rounded: "{rounded.control}"
    size: 24px
---

# OwnSSH

## Overview

OwnSSH is a desktop SSH and SFTP client for people who run their own servers. It
is open all day next to other work, so the window stays quiet and what is inside
it, the terminal and the files, carries the colour.

The look comes from a server rack: graphite metal, aqua fibre patch cords, and a
coloured tag on every cable. The tag is the signature. Each server has one, and
it is the same in the list, on its tabs and on its transfers, so production is
never taken for staging.

## Colors

- Surfaces are one neutral graphite ramp. The edges of the window (sidebar, tab
  bars) are darkest, panes are a step up, whatever floats is a step above that.
- Text has three roles: text, secondary, muted. All of them reach 4.5:1 on every
  surface they are used on.
- `primary` means selected, active or in progress, and nothing else. It is not
  used for buttons.
- A server's own colour appears only on its tag. It never fills a progress bar:
  a red bar reads as an error.
- `success`, `error` and `warning` only carry their meaning. Success leans to
  yellow to stay apart from the accent.
- The sixteen terminal colours belong to the user's programs and are not part of
  this palette.

## Typography

The interface uses the system's own font: Segoe UI on Windows, San Francisco on
the Mac. Sizes and dates in tables, paths and fingerprints are set in the
terminal's font so that figures line up.

There are four sizes. Body is the default, meta is for whatever describes
something else, title is for dialogs, code is for the six-digit pairing code.
Hierarchy comes from colour before size, and never from capitals.

## Layout

Everything sits on a 4px grid. Fields in a dialog are 8px apart, groups are
divided by a hairline with 12px on both sides, buttons stand 16px below the last
field on the right. Panes are divided by a 1px line that can be grabbed 3px to
either side.

## Elevation & Depth

Depth comes from the step in surface and a hairline. Only what really floats,
dialogs, menus and transfer cards, has a shadow, and it is neutral. A dialog dims
the window behind it.

## Shapes

Controls and rows 6px, cards 10px, windows 12px. An inner corner is the outer one
minus the padding between them. Selected file rows have no corners and touch, so
a range reads as one block.

## Motion & Micro-interaction

Hover is a change of surface, never of size. Things move only to explain
something: a drop target fades in, a progress bar grows. A spinner is shown only
while the size of the work is unknown.

## Voice & Content Strategy

Sentence case. A label says what the thing is ("Private key file"), a button says
what it does ("Create & connect"). Short strings end without a period; paragraphs keep
theirs. Warnings say what would happen, in plain words.

## Components

- **Server row**: tag, glyph, name over address. The port is shown only when it
  is not 22. The server of the tab in front has a raised row.
- **Tab**: tag, title, kind, close. The front tab of the active pane has a 2px
  accent line on top; front tabs of other panes have a neutral one.
- **Dialog**: title, fields, one primary button at the bottom right.
- **Primary button**: off-white. A dialog has at most one.
- **Danger button**: only for what cannot be undone.
- **Transfer card**: the server's tag and name, then one line per file.

## Do's and Don'ts

- Do take every colour, size and corner from `src/ui/theme.rs`, and build dialogs
  and buttons from `src/ui/widgets.rs`.
- Do change this file and `theme.rs` together.
- Don't tint surfaces, borders or text.
- Don't use the accent for decoration.
- Don't give icons a colour of their own.
- Don't add gradients or glows.
