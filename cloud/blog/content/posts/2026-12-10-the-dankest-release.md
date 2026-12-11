---
title: "4.2.0 r69: the Dankest Release"
date: 2026-12-10
draft: false
---

Okay. We're here. **Secpar 4.2.0 r69.** Yes, sixty-nine. Yes, on purpose. Nice.

This one ships on **every platform at once**: Windows, Linux (AppImage and Arch), Android, and Mac, both Intel and Apple Silicon. Nobody gets left behind for the dankest release.

## How we got to r69 (the "elaborate" naming)

Secpar started on **November 4, 2026** as a fork of PC Remote. The first builds were literally `3.0.3-secpar-preview.1`, `.2`, `.3`... I got to preview 19 in three days and decided that was silly. So I ran the versions up properly: 3.1, 3.2, all the way to 3.9 *in one day*, then 3.20, then **4.0.0** on November 16 and **4.2.0** on November 21.

Then I had a thought. What if 4.2.0 just... stayed 4.2.0 for a while? Every build after that got a revision number: `4.2.0-r1`, `r2`, `r3`... The math was always going to land somewhere, and now it has. **4.2.0, revision 69.** Took 152 releases and over 700 commits to set up this joke, and it was worth every single one.

After this we go back to boring numbers: 4.2.1 and up. Enjoy it while it lasts.

## The journey, real quick

- **Week one:** the fork becomes Secpar. Pairing through a relay so you can connect from anywhere, accounts with verified email, friends, and guest access you have to actually approve.
- **Week one, still:** a Linux host. Wayland, KDE Plasma, PipeWire capture, gamepads, file transfer. Linux got the same features as Windows.
- **4.0:** one desktop app that both hosts and connects, plus the Android client, all streaming to each other. In 4.0.9 the third-party streaming engines got ripped out. **Every device now streams with Secpar's own engine.**
- **The 4.2.0 revisions:** this is where it went from "works" to "feels good". Frame pacing, latency, full colour (4:4:4) on devices that can handle it, Android TV and Chromecast, a stats bar, a whole lot of polish.
- **Mac:** the Mac client showed up as previews this month, and as of r69 it's a real release.

## What's actually new in r69

**A new look.** Desktop and Android got a fresh coat that matches across platforms. Jump back into the computer you used last, Friends has its own page again with permissions right there, and settings run down the side when the window is wide. The logo and icon stay exactly as they are, because those are already perfect.

**Android on a big screen.** Plug a Samsung phone into a monitor for DeX, or open Secpar in an Android desktop window, and it now looks like the desktop app instead of a stretched phone: tabs along the top, your computers in a list next to the one you picked, Settings down the side. The mouse gets hover, right-click menus and Ctrl-click to pick files, and Ctrl+1, 2 and 3 switch tabs. (Yes, this is why r69 got re-released. Again.)

**Files got serious.** Pick a bunch of files and download them in one go, sort by column, filter, and click through the path. Transfers show speed and time left. On your own computers you can now make folders, rename, move and delete. Delete asks first, and friends can't touch your files. You can also turn this off on the host with the new Change files switch.

**Wi-Fi hiccups don't wreck the picture anymore.** I stream from my desktop to my laptop over Wi-Fi, and a hiccup used to turn the picture into blocky JPEG soup, sometimes leaving a chunk of garbage stuck on screen. Now:
- A broken frame is held back until the picture heals, so a hiccup shows as a tiny freeze instead of blocks.
- Frames that go missing entirely get asked for again.
- The heal itself is shorter, and the client keeps asking for it until it actually happens.

Android got all of this too.

**The host fights for its CPU.** It turns out a busy PC (big builds, or a couple of Android emulators chewing through the processor) was starving the stream. The host now runs its video, network and loss-recovery work at high priority, so the stream comes first.

**Your mic, on the other computer.** Connecting to a Linux host? Turn on Microphone in the stream menu and apps on that computer see a "Secpar Microphone" with your voice. The host owner switches it on under Hosting first, and friends only get it if you let them.

**Host restarts don't kick you out.** When the computer you're connected to restarts Secpar (say, for an update), your client waits, reconnects by itself and carries on. No more clicking Retry.

**Stream stats is one click.** Turn on Stream stats in the stream menu and the stats bar shows everything right away. You can send logs from there mid-stream too, which is great for people like me who send logs every five minutes.

## Thanks

To everyone who sent logs (mostly me, from my laptop, lol), and to the robots who read them at all hours. Grab r69 from the [downloads](/#downloads).

Stay dank. ✌️

— che
