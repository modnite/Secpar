# Secpar app UI: which version is better?

You are one judge on a design council. This directory holds two captures of the whole user interface of Secpar, in folders `A` and `B`. One is newer than the other; you are not told which. Other judges answer independently and you will never see their answers.

This is a review, not an implementation task. Do not create, edit, or delete any file. Read files only.

## Product

Secpar is a low-latency remote desktop and game streaming app (in the spirit of Parsec) for Windows, Linux, macOS and Android. People use it to stream their own PCs and friends' PCs: they pick a computer and connect, manage friends who share computers, move files, and tune client and host settings. The owner wants it lightweight, bold and polished to the fidelity of a high-end design mockup, with the same design on desktop and Android.

## Evidence

Each folder has the same layout: `manifest.json` describes every image. Open the matching images side by side.

## What to decide

For each criterion say which capture is better, `A`, `B`, or `same`: hierarchy (the main task on each screen is the most prominent thing), fit (layouts use every window size well, nothing clipped, slit-like or stranded), consistency (spacing, type, radii, controls consistent across screens and between desktop and Android), clarity (every element earns its place, short labels, nothing shown twice, states read at a glance), polish (contrast, depth, icon quality, alignment, high-end finish). Then say which is better **overall** for the person using this UI. Answer `same` when you cannot name a concrete difference that matters to them.

Name every **regression**: something that works in one capture and is broken or worse in the other. Give the file and where in it.

## Settled decisions

- The "Signal" visual direction: near-black surfaces, mint accent (#00e0a0-ish) for primary actions and active states, orange kept only in the logo and the thin mint/orange line under the header, bold geometric sans headings, pill-shaped tabs, chips and buttons, ping bars (small vertical latency bars) as the signature element. Judge execution, not the direction.
- Sans-serif type only. Dark theme is the default.
- Settings has exactly three sections: Client, Host, General. General stays ONE page (account, security, linked devices, updates, logs together).
- One indicator per state: never stack two cues for the same thing (e.g. a dot plus a badge plus a colour). Never show the same information twice on a screen.
- UI copy is terse and human. No explanatory filler sentences.
- Pairing happens only through accounts and friends. There is no code/QR pairing and none should be proposed.
- The in-stream bar is a floating logo button that expands into a slim bar at the top. Streams are always landscape; the stream bar is never judged in portrait.
- In-app banners are paired with system notifications (that pairing is not redundancy).
- Desktop uses a top tab bar (Computers, Friends, Files, Settings). Android phones in portrait use a bottom icon tab bar; Android landscape and DeX put the same tabs at the top. Files on desktop is a tab; on Android files are reached from a computer card chip.
- Android is a client only: its Settings have Client and General, and no Host section.
- Scrollbar handles are solid mint with no track, at the window's right edge (owner's choice).
- The bar's speaker button with its dropdown is allowed; the rule is only that the stream menu has no separate Audio page.
- The preview image on Computers is a stand-in sample (grey blocks), not real content; judge its frame and size, not its picture.

A difference that only follows one of these is not a reason to prefer either capture.

## Output

End your reply with exactly one fenced `json` block and nothing after it:

```json
{
  "better": { "hierarchy": "A | B | same", "fit": "A | B | same", "consistency": "A | B | same", "clarity": "A | B | same", "polish": "A | B | same", "overall": "A | B | same" },
  "why": "one or two sentences on the overall choice",
  "regressions": [
    { "worse_in": "A | B", "evidence": "file path(s) and where", "what": "what is worse" }
  ]
}
```
