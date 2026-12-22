# Cast Relay

Cast YouTube to a TV in full quality, when its own YouTube app won't:
Cast Relay shows up in the YouTube app as a screen to cast to, and plays
what is cast on a DLNA TV on the same network, converted to what the TV
plays (H.264 or HEVC, AC-3 or AAC). It runs on a Windows computer, or on
an Android phone itself.

## Why

Some older smart TVs still have a YouTube app, but a limited one: on an
older Samsung (UE55H6200, 2014) it offers 720p at most, though the TV's
screen is Full HD and its player plays Full HD videos. Others have lost
their YouTube app altogether, as YouTube stopped supporting it, and can't
be cast to at all. Yet their player still plays what it is sent over DLNA,
in full quality. Cast Relay takes the video from YouTube in the quality
chosen and sends it to the TV that way, with the audio tracks and
subtitles wanted, while the phone stays the remote, as when casting to a
TV that casts. No box (a Chromecast, a Fire TV) is needed, nor another
remote or input to switch to: a computer at home, one that may already
serve the TV its videos over DLNA, does it. Any DLNA renderer will do.

![The Cast Relay window](docs/window.png)

## What it does

- **A screen to cast to.** Phones on the network see *"&lt;the TV's
  name&gt; via &lt;the computer's name&gt;"* in the cast list, one for
  each TV found (or those chosen); playing, pausing and seeking are done
  from the phone, as with a TV that casts.
- **Plays on the TV.** The video is fetched with yt-dlp and converted live
  by FFmpeg to H.264 or HEVC and AC-3 or AAC (on a graphics card or the
  phone's encoder, if wished), scaled to the TV's resolution, and served to
  the TV over DLNA.
- **Audio tracks and subtitles.** The languages chosen are put in as
  tracks the TV can switch between (Matroska), the original audio first if
  wished; subtitles as tracks too, or burned into the picture for a TV that
  doesn't show them. YouTube's automatic subtitles too, if wished.
- **Seeking.** Matroska with its index (Cues) made up front, so the TV can
  seek in a video that is still being converted.
- **A Windows service.** It runs in the background, started with the
  computer; the window sets it up and shows its state, its settings and
  its log.
- **Or an Android app.** The phone itself relays (see
  [Android](#android)): no computer needed.

## Requirements

- A computer with Windows 10 or 11 (the window: the Windows App Runtime,
  WinUI 3), or a phone with Android 8 or newer (64-bit ARM). Linux: the
  command line only, so far.
- **FFmpeg** and **yt-dlp**. The Android app has them inside. On Windows
  the window downloads both when they are missing (into the `FFmpeg` and
  `yt-dlp` folders beside Cast Relay), or they can be put there by hand.
  Cast Relay keeps yt-dlp up to date itself (daily, and when it fails), as
  YouTube changes often.
- A TV (or any DLNA renderer) on the same network.

## Installing

### Windows

1. Put `cast-relay.exe` in a folder of its own that you can write to (say
   `C:\Apps\Cast Relay`; not in your user profile, which the service
   can't read; in `Program Files` the window can't download FFmpeg and
   yt-dlp beside it) and open it.
2. **Install** the service. Windows asks to run it as an administrator.
3. Let Cast Relay through the **firewall** when it says it is blocked.

The service runs as Local Service, started with the computer. Its settings
and log are in `%ProgramData%\cast-relay`; it may write in the `yt-dlp`
folder beside the program alone (to update yt-dlp). Settings changed are
saved with **Save**, and apply when the service is restarted (offered
then).

### Android

<img src="docs/android.png" alt="The Cast Relay app on Android" width="300">

1. Install `cast-relay.apk` from the release (allow installing apps from
   the browser or file manager when the phone asks).
2. Open it, allow **Nearby devices** (the local network) and
   **notifications**, and turn **Use Cast Relay** on.

The phone relays itself, no computer needed, and converts with its own
hardware encoder. It runs in the background, shown by a notification,
also with the screen locked; started again when the phone is switched on
(**Advanced**). Idle it only listens for the apps' searches; it keeps the
Wi-Fi at full speed and the processor awake only while a video plays. A
phone's processor converts less than a computer's: **Highest quality
downloaded** at Full HD plays smoothly, more depends on the phone.
Settings are saved at once, and apply when Cast Relay is restarted
(offered at the bottom).

### Then

Every TV on the network is offered; **Devices → Chosen devices** keeps to
those ticked. The phone lists *"&lt;the TV's name&gt; via &lt;the computer's
or phone's name&gt;"* when casting (**Advanced → Name** sets another name:
it tells apart the same TV offered from two computers, or a computer and
a phone).

## Networks

Cast Relay is always reachable from the local network only, never from
the internet. On Windows it is let through the firewall on private
networks, and on public networks as well when the computer is on one
(Windows 11 makes even home networks public by default).

On a laptop or a phone that joins other networks (a café), **Advanced →
Networks served → Chosen networks** keeps Cast Relay to the networks
ticked, say at home; elsewhere it isn't offered (the phone waits, stopped,
until back on one, never serving on mobile data). A Wi-Fi with a password
(WPA2, WPA3) is told by its name: the device joins it only if it knows
the password too, so a network of the same name set up by someone else
can't pass for it. A cable's network is told by its router (its MAC
address; there is no password to go by), and so is a Wi-Fi without a
password (on a phone by its access point's address), shown so: weaker, as
the address is no secret (the Wi-Fi a router runs sends one next to it to
anyone near), but better than nothing. `cast-relay networks` lists them on
Windows.

Android tells an app in the background the Wi-Fi's name only with the
location permission (*Precise*, then *Allow all the time*): it is asked
for when networks are chosen, with the reason said first. Cast Relay reads
the Wi-Fi's name alone.

## Settings

The same in the Windows window and the Android app, but where marked.

**Playing**

| Setting | |
| --- | --- |
| Devices | All TVs (DLNA renderers) found, also those switched on later, or the ones ticked. |
| Device resolution | The picture is scaled to fit it (never enlarged). |
| Highest quality downloaded | The quality fetched from YouTube. |
| The original audio first | The video's own audio as the first track. |
| More audio tracks, Subtitles | Languages to put in as tracks, in the order given (drag to reorder). |
| YouTube's automatic subtitles | When a chosen language has no subtitles of the video's own (recognized speech, often wrong). |
| Burn the subtitles into the picture | For a TV that doesn't show subtitle tracks. |
| Format | Matroska (tracks to switch between, seeking) or MPEG-TS (for a TV that can't play Matroska). |
| Picture codec | H.264 (any TV), or HEVC: about half the data for the same picture, for newer TVs. |
| Sound codec | AC-3 (Dolby Digital: nearly any TV, passed on to an amplifier), or AAC for devices without AC-3. |
| Control the device's volume from the apps | Off: the TV's volume is left alone (an amplifier turned instead). |

**Advanced**

| Setting | |
| --- | --- |
| Language | The window's (the app's): as the system is set, Czech, or English. |
| Port | Windows: the port the TV and the phones reach Cast Relay on. |
| FFmpeg path | Windows. Empty: the one in the `FFmpeg` folder, else the one on the PATH. `ffmpeg`: the PATH's alone. |
| Log level | Errors only, normal, or detailed. |
| Picture converted by | The processor, or a graphics card: NVIDIA's or AMD's (several times as fast), Intel's (untried). Offered are the cards converting works on. On Android: the phone's encoder (by default), or its processor. |
| Data rate to the device | Automatic (as the video needs: Full HD about 6–10 Mbit/s in H.264, less in HEVC), or a limit for a weak Wi-Fi. |
| Networks served | All networks, or the chosen ones alone. |
| Name | After *via* in the TVs' names in the apps; empty: the computer's (the phone's) name. |
| Start when the phone is switched on | Android: on by default. |

## Command line

`cast-relay.exe` without arguments opens the window. With them:

```
cast-relay devices                     # the TVs on the network
cast-relay receive                     # be a screen to cast to (what the service runs)
cast-relay cast <URL or YouTube ID>    # play a video on the TV
cast-relay play --device <TV> <URL>    # play a URL on the TV
cast-relay pause|resume|stop|status --device <TV>
cast-relay seek --device <TV> <time>
cast-relay service install|uninstall|start|stop|restart|status
cast-relay gui                         # the window
```

`--config <file>` uses another settings file. `cast-relay help <command>`
tells more.

## Building

In Docker, for Windows (cross-compiled), Linux or Android:

```
build/build.sh windows
build/build.sh linux
build/build.sh apk
build/build.sh test
```

`apk` builds the core for Android and the app around it (Gradle, the
Android SDK and NDK in Docker), signed with a key kept in the Docker
volume `cast-relay-android-key` (made once, with its password beside it,
in `release.properties`).

## Licence

MIT (see `LICENSE`). Bundled into the Windows build: the service wrapper
[WinSW](https://github.com/winsw/winsw) (MIT, `licenses/WinSW.txt`). The
language names come from the [Unicode CLDR](https://cldr.unicode.org/)
(Unicode License v3, `licenses/CLDR.txt`). FFmpeg and yt-dlp are not
bundled; they are downloaded from their own releases (FFmpeg: BtbN's
builds, linked from ffmpeg.org) and run as programs of their own.

The Android app bundles FFmpeg ([FFmpegKit](https://github.com/sk3llo/ffmpeg_kit_flutter_android),
full-gpl) and [youtubedl-android](https://github.com/yausername/youtubedl-android)
(yt-dlp and Python), both under the GPL 3, so the app as a whole is
distributed under the GPL 3; its notices are in the app (**Advanced →
Licences**) and in `android/app/src/main/assets/licenses.txt`.
