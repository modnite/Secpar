# Secpar app UI design review: independent judge brief

You are one judge on a design council. Score the whole user interface of Secpar from the evidence in this directory. Other judges score the same evidence independently; you will never see their scores and they will never see yours. Judge only what the evidence shows.

This is a review, not an implementation task. Do not create, edit, or delete any file. Do not run builds or tests. Read files only.

## Product

Secpar is a low-latency remote desktop and game streaming app (in the spirit of Parsec) for Windows, Linux, macOS and Android. People use it to stream their own PCs and friends' PCs: they pick a computer and connect, manage friends who share computers, move files, and tune client and host settings. The owner wants it lightweight, bold and polished to the fidelity of a high-end design mockup, with the same design on desktop and Android.

The owner asked to polish the entire UI. Their most recent complaint: on a phone in landscape, the computer preview thumbnail was "basically a slit".

## Evidence

- `manifest.json` lists every image with its platform, state and window size. Read it first.
- `desktop/`: every main desktop screen at 1280x720 and at a small 640x400 window.
- `android/`: the main Android screens on a phone in portrait, phone landscape, small phone and a tablet/desktop (DeX) window.

Open every image.

## Rubric

Use whole numbers from 0 to 10 for each criterion and overall. Apply these anchors.

- **10**: you cannot name a concrete defect for this criterion that the evidence shows.
- **8–9**: only minor polish defects.
- **5–7**: noticeable defects a careful person would hit in normal use.
- **2–4**: defects that defeat the criterion's purpose in common cases.
- **0–1**: the criterion fails broadly.

Any score below 10 must be justified by at least one finding.

1. **hierarchy.** On each screen the thing a person came to do (pick a computer and Connect, answer a friend request, change a setting, move a file) is the most prominent element; secondary controls recede; headings and grouping make the order obvious.
2. **fit.** Every layout uses its window well at every size shown (small desktop window, phone portrait, phone landscape, small phone, tablet/DeX): nothing clipped, squashed, overlapping, slit-like or stranded in empty space; touch targets are comfortable on Android.
3. **consistency.** Spacing rhythm, alignment, type scale, radii, control styles and colours are consistent across screens, and desktop and Android look like the same product (same controls for the same settings, e.g. toggles vs checkboxes).
4. **clarity.** Every element earns its place; labels are short and plain; nothing is shown twice; states (empty, error, signed out, active) read at a glance.
5. **polish.** Finish and craft: contrast and legibility, depth (surfaces, shadows, gradients), icon quality and sizing, text baseline alignment, the feeling of a deliberate, high-end design rather than a default toolkit look.

Then give an **overall** score from 0 to 10 for the UI as a whole, as the person using it would experience it, and a one-sentence **verdict** in plain words.

## Settled decisions

These are deliberate. Do not deduct for them and do not propose reversing them. If the evidence shows one implemented incorrectly, that is a defect.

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

Anything not listed is open, including whether an element should exist at all.

## Output

End your reply with exactly one fenced `json` block and nothing after it:

```json
{
  "verdict": "one sentence: what you think of this UI",
  "scores": { "hierarchy": 0, "fit": 0, "consistency": 0, "clarity": 0, "polish": 0, "overall": 0 },
  "findings": [
    {
      "criterion": "hierarchy | fit | consistency | clarity | polish",
      "severity": "high | medium | low",
      "evidence": "file path(s) and where in the image",
      "defect": "what is wrong, concretely",
      "fix": "a concrete design change that would remove it"
    }
  ],
  "strengths": ["up to three things that already work well and must be kept"]
}
```

Use these keys for the criteria, spelled exactly: hierarchy, fit, consistency, clarity, polish. Findings describe what the evidence shows, not guesses about code. One defect per finding.
