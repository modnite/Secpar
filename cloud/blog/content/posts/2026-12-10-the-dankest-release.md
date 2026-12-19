---
title: "4.2.0 r69: the Dankest Release"
date: 2026-12-10
author: modnite
draft: false
---

Okay. We're here. **Secpar 4.2.0 r69.** Yes, sixty-nine. Yes, on purpose. Nice.

This one ships on **every platform at once**: Windows, Linux (AppImage and Arch), Android, and Mac, both Intel and Apple Silicon. Nobody gets left behind for the dankest release.

## How we got to r69 (the "elaborate" naming)

Secpar started on **November 4, 2026** as a fork of PC Remote. The first builds were literally `3.0.3-secpar-preview.1`, `.2`, `.3`... I got to preview 19 in three days and decided that was silly. So I ran the versions up properly: 3.1, 3.2, all the way to 3.9 *in one day*, then 3.20, then **4.0.0** on November 16 and **4.2.0** on November 21.

Then I had a thought. What if 4.2.0 just... stayed 4.2.0 for a while? Every build after that got a revision number: `4.2.0-r1`, `r2`, `r3`... The math was always going to land somewhere, and now it has. **4.2.0, revision 69.** Took 152 releases and over 700 commits to set up this joke, and it was worth every single one.

After this we go back to boring numbers: 4.2.1 and up. Enjoy it while it lasts.

## The journey, real quick

- **Week one:** the fork becomes Secpar. A relay so you can reach your PC from anywhere, accounts with verified email, friends, and guest access you have to actually approve.
- **Week one, still:** a Linux host. Wayland, KDE Plasma, PipeWire capture, gamepads, file transfer. Linux got the same features as Windows.
- **4.0:** one desktop app that both hosts and connects, plus the Android client, all streaming to each other. In 4.0.9 the third-party streaming engines got ripped out. **Every device now streams with Secpar's own engine.**
- **The 4.2.0 revisions:** this is where it went from "works" to "feels good". Frame pacing, latency, full colour (4:4:4) on devices that can handle it, Android TV and Chromecast, a stats bar, a whole lot of polish.
- **Mac:** the Mac client showed up as previews this month, and as of r69 it's a real release.

## What's actually new in r69

*Updated December 13: r69 kept growing after launch, so this post did too. Mic on Windows hosts, camera passthrough, picking your mic and camera, two-step sign-in, the native cursor, the one-row stream bar, crash reports, portable builds and a smaller installer all landed in r69 respins. If you grabbed r69 early, download it again.*

**A new look.** Desktop and Android got a fresh coat that matches across platforms. Jump back into the computer you used last, Friends has its own page again with permissions right there, and settings run down the side when the window is wide. The logo and icon stay exactly as they are, because those are already perfect.

**Android on a big screen.** Plug a Samsung phone into a monitor for DeX, or open Secpar in an Android desktop window, and it now looks like the desktop app instead of a stretched phone: tabs along the top, your computers in a list next to the one you picked, Settings down the side. The mouse gets hover, right-click menus and Ctrl-click to pick files, and Ctrl+1, 2 and 3 switch tabs. (Yes, this is why r69 got re-released. Then I kept adding stuff and it got re-released a few more times. Still r69. That's the rule.)

**Files got serious.** Pick a bunch of files and download them in one go, sort by column, filter, and click through the path. Transfers show speed and time left. On your own computers you can now make folders, rename, move and delete. Delete asks first, and friends can't touch your files. You can also turn this off on the host with the new Change files switch.

**Wi-Fi hiccups don't wreck the picture anymore.** I stream from my desktop to my laptop over Wi-Fi, and a hiccup used to turn the picture into blocky JPEG soup, sometimes leaving a chunk of garbage stuck on screen. Now:
- A broken frame is held back until the picture heals, so a hiccup shows as a tiny freeze instead of blocks.
- Frames that go missing entirely get asked for again.
- The heal itself is shorter, and the client keeps asking for it until it actually happens.

Android got all of this too.

**The host fights for its CPU.** It turns out a busy PC (big builds, or a couple of Android emulators chewing through the processor) was starving the stream. The host now runs its video, network and loss-recovery work at high priority, so the stream comes first.

**Your mic and your camera, on the other computer.** Hit the mic button in the stream bar and apps on the host see a "Secpar Microphone" with your voice. That works on Windows and Linux hosts, from desktop and Android. The camera button does the same with your webcam or phone camera, and apps see a "Secpar Camera". The host owner switches each one on under Host first (Microphones from devices, Cameras from devices). Friends only get the mic if you let them, and the camera only goes to your own computers. On a Linux host, load v4l2loopback once for the camera.

**Pick your mic and camera.** There's a little arrow next to the mic and camera buttons in the stream bar now. Tap it and pick which one goes over, and it switches mid-stream without dropping anything. The same choice lives in Settings > Client. On a phone you can pick Speakerphone, so you're not stuck talking into the earpiece mic like it's 2004, plus any headset, USB or Bluetooth mic, and front or back camera. Each device's camera also shows up on the host with its own name now, instead of all of them borrowing the name of whichever laptop got there first.

**Crash reports.** If Secpar ever falls over, it writes down where, and the next time you open it the report goes to me along with the logs. You get a little banner saying so. Speaking of which, the camera used to crash some Windows laptops the second you turned it on. Fixed.

**Portable builds, and a smarter download button.** Windows and Linux now come as portable copies too: unzip, run, done. Nothing gets installed, and they still update themselves in place. The Windows portable one is for connecting to your stuff (hosting needs the installer, since that's where the service and drivers live), and the Linux one hosts as well. The download button on the site now figures out what you're on and hands you the right file, the way browser and chat app sites do. Everything else sits right under it, sorted by system.

**Your account got locks.** Turn on two-step sign-in in Settings > General and every sign-in asks for a code from an authenticator app after your password, so a leaked password alone gets nobody into your computers. You get backup codes in case your phone takes a swim. There's also Sign out everywhere, and an email whenever a new device signs in to your account.

**The cursor is your cursor now.** The host's pointer shows up as your device's own cursor, so it moves with zero lag and has the right shape: text beam, hand, resize arrows, all of it. Pick Host's or This device's look under Client > Mouse > Cursor look.

**One slim stream bar.** The stream menu and the stats bar merged into one row. Click the Secpar logo in the corner and it unfolds: name, ping bars, the numbers, Resolution, Display and Decoder dropdowns, then buttons for mute, mic, camera, stream details, full colour, send logs, fullscreen and Disconnect. It stays one row no matter what, and on a small window the numbers step aside so the buttons always fit. It's a little see-through, so you can still see what's behind it.

**Mouse drags stick.** Holding a button and dragging used to let go partway through sometimes. Now a drag stays held until you let go, on every client.

**Two people on one PC.** I use my phone and my Mac on the same host at the same time a lot. The host now splits the upload between everyone connected and spaces out each viewer's frames, so one stream doesn't trip up the other.

**A smoother Windows picture.** No more doubled frames, and the quality doesn't pulse up and down anymore.

**Smaller downloads.** The Windows installer went from about 16 MB to about 10 MB, and Setup installs Secpar itself now. Every other download got a bit smaller too, thanks to trimmed fonts.

**The Mac is a real client.** It decodes video in hardware now and shows every frame the moment it arrives, so it's way smoother. Controllers work, and system shortcuts go to the host once you allow Secpar under Accessibility.

**Host restarts don't kick you out.** When the computer you're connected to restarts Secpar (say, for an update), your client waits, reconnects by itself and carries on. No more clicking Retry.

**Relay hiccups don't end the stream.** If the connection to the host drops for a moment, the stream waits up to 20 seconds for it to come back instead of giving up.

**Send logs is one click.** It's a button right in the stream bar, which is great for people like me who send logs every five minutes. A little "Logs sent" line tells you it worked.

## Thanks

To everyone who sent logs (mostly me, from my laptop, lol), and to the robots who read them at all hours. Grab r69 from the [downloads](/#downloads).

Stay dank. ✌️

— modnite
