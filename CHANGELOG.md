## 2.16.1 (2026-12-24)

### Fixes

- The back button now names the page it goes to after you go back by [simply-sunny](https://github.com/simply-sunny)
- Optional bundle mods you turned on now keep updating after an instance moves to a new Minecraft version, and mods the new version no longer includes are removed by [Wyvest](https://github.com/Wyvest)
- A mod you installed yourself now stays on until the newer version from a bundle has finished downloading
- Mod updates for your last played instance now download when OneClient opens, and slow downloads ask whether to wait or play
- Fixed the launcher sometimes using all of the memory on startup by [rozwader](https://github.com/rozwader)
- The OneClient mod no longer updates bundles itself in instances where the launcher already does by [Wyvest](https://github.com/Wyvest)

## 2.16.0 (2026-12-17)

### Features

- Dropping a skin PNG on the launcher opens Wardrobe -> Skins -> Add skin with the file filled in, instead of importing it as a resource pack. by [simply-sunny](https://github.com/simply-sunny)

### Fixes

- Fixed bundle mods missing after a slow first download by [Wyvest](https://github.com/Wyvest)
- Bundle updates no longer raise a loader version you picked by [Wyvest](https://github.com/Wyvest)
- Signed-out, offline and disconnected Poly+ chat states no longer send crash reports by [Wyvest](https://github.com/Wyvest)
- Offer Verify Files when the game reads a damaged class, and have it clear the remapped game jar cache by [Wyvest](https://github.com/Wyvest)
- Fixed garbled characters in the warning shown when disabling a needed mod by [simply-sunny](https://github.com/simply-sunny)
- Added duplicating instances in cluster settings by [rozwader](https://github.com/rozwader)
- Write a crash report when the launcher fails before logging starts by [Wyvest](https://github.com/Wyvest)
- The "Folder in use" button now says which instance is using the shared game folder by [Wyvest](https://github.com/Wyvest)
- Clicking beside an image in the mod gallery viewer closes it by [notzorba](https://github.com/notzorba)
- Pinned Mojang and Corretto Java 25 builds with known GC bugs are now replaced by a fixed build by [Wyvest](https://github.com/Wyvest)
- Start maximized now works on Linux X11 window managers by [Wyvest](https://github.com/Wyvest)
- Thread dump button on the Live Log by [oiupoyt](https://github.com/oiupoyt)
- Lowered the default game memory to 1.5 GB on machines with about 4 GB of RAM by [Wyvest](https://github.com/Wyvest)
- Show a confirmation dialog after uploading logs to mclo.gs by [k0shir0](https://github.com/k0shir0)
- Send the game version and loader with mod downloads from Modrinth by [Wyvest](https://github.com/Wyvest)
- The Java download from Mojang uses the same servers as the game files, so networks that block the legacy host no longer stop Java from installing by [Wyvest](https://github.com/Wyvest)
- Mods a .mrpack lists as .disabled are installed switched off instead of enabled by [notzorba](https://github.com/notzorba)
- Show native out of memory crashes as the PC running out of memory. by [Wyvest](https://github.com/Wyvest)
- Fixed the launcher not opening when the OPENSSL_ia32cap environment variable is set by [Wyvest](https://github.com/Wyvest)
- Find OSL modules on Modrinth when installing a missing mod by [Wyvest](https://github.com/Wyvest)
- The description on a playtime badge lines up with its title on scaled displays by [notzorba](https://github.com/notzorba)
- Replace a damaged cached copy when the same file is imported or downloaded again by [Wyvest](https://github.com/Wyvest)
- Retry version and asset metadata cut off mid-download instead of failing the launch by [Wyvest](https://github.com/Wyvest)
- Search installed mods by their author by [oiupoyt](https://github.com/oiupoyt)
- Stopped the launcher from retrying a failed sign-in renewal on every request, which got accounts rate limited until a restart by [Wyvest](https://github.com/Wyvest)
- The Play button on a theme card stays readable when the theme has a light accent color by [notzorba](https://github.com/notzorba)
- Overview badges can be translated, and the Sessions and Days played cards can take a unit by [notzorba](https://github.com/notzorba)
- Long mod names in the Updates available popup are cut off with an ellipsis instead of running over the buttons by [notzorba](https://github.com/notzorba)
- Outfits and Skins no longer leave an empty gap under the tabs by [simply-sunny](https://github.com/simply-sunny)
- Fixed a sign-in error after wearing or adding a skin by URL in the wardrobe by [Wyvest](https://github.com/Wyvest)
- Let the game save before Stop kills it on Windows by [Wyvest](https://github.com/Wyvest)

- Make curseforge blocked modpacks be downloadable manually. by [rozwader](https://github.com/rozwader)

## 2.15.1 (2026-12-17)

### Fixes

- Keep updating bundle mods after an instance moves to a new game version
- Bring back bundle mods removed from instances on a retired game version
- Keep a cluster's mods when its game version stops getting bundles

## 2.15.0 (2026-12-13)

### Features

- Added a CLI by [LynithDev](https://github.com/LynithDev)
- Added an Environment Variables setting, globally and per instance by [MizoWNA](https://github.com/MizoWNA)
- Versions can be sorted by Minecraft version, newest or oldest first by [MizoWNA](https://github.com/MizoWNA)

### Fixes

- Cap the live game log and make its size a setting by [r00tkrnl](https://github.com/r00tkrnl)
- Browse says "1 result" instead of "1 results" for a single match by [simply-sunny](https://github.com/simply-sunny)
- Fixed bundle updates switching off a mod you already run by [Wyvest](https://github.com/Wyvest)
- Capes with a glow layer show it in the wardrobe preview by [Wyvest](https://github.com/Wyvest)
- Clear foreign files from natives folders. by [Wyvest](https://github.com/Wyvest)
- Client and server filters now only show 'required' instead of 'optional' by [Wyvest](https://github.com/Wyvest)
- Turned off the Sync to Cloud toggle while cloud sync is not available yet by [Wyvest](https://github.com/Wyvest)
- The folder button on the cluster page header opens the instance's own folder, matching the Versions page row button, instead of the shared group folder that shared-cluster instances used to land in by [Abasing](https://github.com/Abasing)
- Ctrl+K and Cmd+K focus the search bar the same way Ctrl+F already did by [r00tkrnl](https://github.com/r00tkrnl)
- The crash dialog no longer blames a pack the game skipped, or the mod loader, for a crash by [Wyvest](https://github.com/Wyvest)
- Fixed the OneClient logo missing from the Discord status by [realvossis](https://github.com/realvossis)
- Added setting to not ask for switching accounts on cluster when trying to launch on different account then before by [rozwader](https://github.com/rozwader)
- Added GameMode and MangoHud toggles to the Minecraft settings on Linux by [MizoWNA](https://github.com/MizoWNA)
- Import resource packs and shaders from your Minecraft folder with the "From Minecraft" button by [Wyvest](https://github.com/Wyvest)
- Java downloads that publish a checksum resume after a dropped connection, and a failed Java download lets you pick another vendor or a folder instead of failing the launch by [Wyvest](https://github.com/Wyvest)
- Deleted Java installs and deleted instances no longer linger in the Java list or block removing Java by [Wyvest](https://github.com/Wyvest)
- Name the Java flag that stops the game starting. by [Wyvest](https://github.com/Wyvest)
- Show Syncing on the launch button during the startup sync by [r00tkrnl](https://github.com/r00tkrnl)
- Recent Minecraft versions now start on Linux Wayland sessions that have no X server (no DISPLAY set) by [Wyvest](https://github.com/Wyvest)
- A loader version you pick in instance settings is kept when you launch by [Wyvest](https://github.com/Wyvest)
- Show the pack.png and a plain name for local resource packs by [Wyvest](https://github.com/Wyvest)
- Launching stops with a clear error when a mod can't be put in the mods folder, instead of starting without it by [Wyvest](https://github.com/Wyvest)
- Name the file in content update notifications by [r00tkrnl](https://github.com/r00tkrnl)
- Onboarding mod cards keep their description off the file size and long titles stay inside the card by [r00tkrnl](https://github.com/r00tkrnl)
- Keep the shared logs links after the game closes by [Wyvest](https://github.com/Wyvest)
- Scroll long prompt bodies by [Abasing](https://github.com/Abasing)
- Copy and open-folder buttons on screenshot tiles. by [simply-sunny](https://github.com/simply-sunny)
- Tags on the instance details page truncate with an ellipsis instead of clipping when a pill runs out of row width by [Abasing](https://github.com/Abasing)
- The wardrobe preview faces front until you pick a cape, wings or a backpack by [Wyvest](https://github.com/Wyvest)

## 2.14.1 (2026-12-04)

### Fixes

- If you change your account in-game, it's also changed in launcher by [Wyvest](https://github.com/Wyvest)
- Bundles that fail to download retry in the background and show up without restarting the launcher by [Wyvest](https://github.com/Wyvest)
- Long mod names on mod cards now end with an ellipsis instead of spilling past the card by [Wyvest](https://github.com/Wyvest)
- The launcher no longer shows "No internet connection" on networks that block Cloudflare by [Wyvest](https://github.com/Wyvest)
- Fixed renamed copies of the same pack getting lost by [Wyvest](https://github.com/Wyvest)
- A damaged mod jar is re-downloaded before launch, and when one still crashes the game the crash dialog names it and offers Verify Files. When the launcher is offline it skips the download and says which file is damaged and that going online will repair it by [Wyvest](https://github.com/Wyvest)
- Added gift codes in wardrobe by [rozwader](https://github.com/rozwader)
- Install latest now picks releases by [Wyvest](https://github.com/Wyvest)
- A Java 25 build picked for a profile is only replaced by a fixed build from the same vendor, never by another vendor by [Wyvest](https://github.com/Wyvest)
- Custom JVM flags that need a newer Java than the one selected no longer stop the game from starting by [Wyvest](https://github.com/Wyvest)
- Added checking if the cluster you're launching has been used by other account and offering to use it
- Vanilla Minecraft 1.5.2 and older play sounds and keep their settings in the instance folder by [Wyvest](https://github.com/Wyvest)
- Added Litematica support in launcher
- Creating an instance from the migrate or invite flow no longer crashes the launcher by [Wyvest](https://github.com/Wyvest)
- The launcher re-downloads missing game assets before launch and explains when it cannot, instead of starting the game to a black screen by [Wyvest](https://github.com/Wyvest)
- Added overrides in modpacks browser
- The mod page sidebar now lists game versions newest first, so current versions are no longer hidden behind the "+N" pill by [Wyvest](https://github.com/Wyvest)
- Added a setting to use the shared resource packs and shaders in a custom instance by [Wyvest](https://github.com/Wyvest)
- The default memory now follows the computer's RAM again, so 8 GB machines that kept the old 4 GB default get 3 GB by [Wyvest](https://github.com/Wyvest)
- Fixed cluster launching with stale gpu choice by [Wyvest](https://github.com/Wyvest)
- The launcher UI uses Vulkan on Windows on ARM to fix a laggy menu by [Wyvest](https://github.com/Wyvest)

## 2.14.0 (2026-11-30)

### Features

- Added emoji search and full emoji browsing to the chat picker by [FlawlessGG](https://github.com/FlawlessGG)
- The wardrobe now supports nameplates, effects, tails and the new cosmetic bundles, and previews them on your player. Cosmetics that support it can be recolored by [LynithDev](https://github.com/LynithDev)
- Added a native Windows ARM64 build by [Wyvest](https://github.com/Wyvest)

### Fixes

- The "Account added" notification now follows the launcher language by [Abasing](https://github.com/Abasing)
- The AUR package now ships the desktop entry under the same name as the deb and rpm packages, so the running window matches it and the taskbar shows an icon by [Abasing](https://github.com/Abasing)
- Stability: the bisect tests no longer race each other for the ops mutex when run in parallel by [Abasing](https://github.com/Abasing)
- Access tokens in quoted command lines are censored again by [r00tkrnl](https://github.com/r00tkrnl)
- Clearing a search bar now keeps the cursor in it by [LynithDev](https://github.com/LynithDev)
- Clearing an instance's Java, game or hook command field now overrides the global value instead of inheriting it by [Wyvest](https://github.com/Wyvest)
- Translations can now reorder month and year headings by [Abasing](https://github.com/Abasing)
- The .deb package now pulls in the libdecor cairo plugin so Minecraft 26.3+ windows get a title bar on GNOME Wayland by [Wyvest](https://github.com/Wyvest)
- Built-in versions can be edited like instances: name, description, tags and background image by [simply-sunny](https://github.com/simply-sunny)
- Java 25 builds older than 25.0.5 are replaced with a newer one, since they have G1 bugs that corrupt the heap and crash the game by [Wyvest](https://github.com/Wyvest)
- The launch log no longer contains access tokens or secret environment values by [r00tkrnl](https://github.com/r00tkrnl)
- The System theme follows your desktop's dark mode on Linux by [tunaseckin](https://github.com/tunaseckin)
- Dropping in mods that the bundles already ship no longer crashes the launcher after pressing install by [LynithDev](https://github.com/LynithDev)
- The pages the browser shows during a Microsoft sign-in now follow the launcher language by [LynithDev](https://github.com/LynithDev)
- Fixed multiple lines in social input by [rozwader](https://github.com/rozwader)
- The crash dialog can now install OneConfig when a mod asks for it as `oneconfigv1` by [Abasing](https://github.com/Abasing)
- Saved sign in tokens can no longer be read by other users of the computer by [r00tkrnl](https://github.com/r00tkrnl)
- Resource packs and shaders copied into an instance folder now show up on the Textures and Shaders pages right away instead of after the next launch by [Wyvest](https://github.com/Wyvest)
- Links only open when they are valid and use an allowed scheme by [r00tkrnl](https://github.com/r00tkrnl)
- Scrolling over a popup on the Versions page no longer sends the page back to Home by [simply-sunny](https://github.com/simply-sunny)
- Showing hidden packages now stays on after searching or leaving the page by [LynithDev](https://github.com/LynithDev)
- Search bars have an X to clear them by [simply-sunny](https://github.com/simply-sunny)
- Ctrl/Cmd+, opens Settings, and Ctrl/Cmd+F or Ctrl/Cmd+L jumps to the search on screen by [simply-sunny](https://github.com/simply-sunny)
- Toggles no longer flash off when list rows scroll into view by [Wyvest](https://github.com/Wyvest)
- Discord Rich Presence now follows the launcher language by [LynithDev](https://github.com/LynithDev)
- Playtime and countdown durations now take their unit letters from the locale by [LynithDev](https://github.com/LynithDev)
- "Don't show again?" in the updates popup is now remembered when you press Cancel or close the popup, not only Proceed by [Wyvest](https://github.com/Wyvest)
- Launch requests that name a path instead of an instance are ignored by [r00tkrnl](https://github.com/r00tkrnl)
- Verify and repair now clears Fabric's cached mod jars, so a corrupt one no longer keeps crashing the game by [Wyvest](https://github.com/Wyvest)
- Automatic Java on Windows on ARM now uses native Java for Minecraft 1.21.2 and newer, and installs it when only an emulated x64 one is found by [Wyvest](https://github.com/Wyvest)
- Windows on ARM installs of the x64 launcher now update to the ARM64 build by [Wyvest](https://github.com/Wyvest)
- ZGC is no longer picked automatically on machines with fewer than 12 cores, matching Poly+ by [Abasing](https://github.com/Abasing)

## 2.13.1 (2026-11-28)

### Fixes

- G1 now targets 50ms pauses and runs System.gc() concurrently instead of as a full GC by [Wyvest](https://github.com/Wyvest)
- Microsoft JDK installs no longer fail with a hash mismatch when Microsoft respins a build by [Wyvest](https://github.com/Wyvest)

## 2.13.0 (2026-11-26)

### Features

- Turning off a mod with a warning now waits a few seconds so the warning gets read first by [LynithDev](https://github.com/LynithDev)
- Imported instances can now turn on OneClient bundles from their settings by [Wyvest](https://github.com/Wyvest)

### Fixes

- Clean up compiler warnings and duplicated helpers by [FlawlessGG](https://github.com/FlawlessGG)
- Custom JVM args that pick a garbage collector no longer turn off compact object headers
- The mod copies prompt shows each copy's version so it's clear why one was skipped by [tunaseckin](https://github.com/tunaseckin)
- First launch now waits longer for bundle files so the game doesn't start with an empty mods folder by [Wyvest](https://github.com/Wyvest)
- Added jumping to lines in logs by [rozwader](https://github.com/rozwader)
- Resource packs you dropped into the packs folder by hand are no longer removed when their link is switched off by [Wyvest](https://github.com/Wyvest)
- Older Intel graphics without Windows 10 drivers can launch the game again by [Wyvest](https://github.com/Wyvest)
- 1.8.9 and other legacy versions now use the profile resolution by [Wyvest](https://github.com/Wyvest)
- Crashes inside the launcher are now written to the launcher log file by [Wyvest](https://github.com/Wyvest)
- Memory presets now stop at half of your computer's RAM by [Wyvest](https://github.com/Wyvest)
- Adding a mod that the bundles already ship no longer crashes the launcher when the copies prompt opens by [tunaseckin](https://github.com/tunaseckin)
- Checking a modpack's mods for updates now says they update with their modpack instead of looking for updates on their own by [Wyvest](https://github.com/Wyvest)
- Reinstalling a disabled mod now turns it back on by [Wyvest](https://github.com/Wyvest)
- Long tooltips are no longer cut off after two lines by [Wyvest](https://github.com/Wyvest)
- The version dropdown no longer lists the version that is already selected by [rozwader](https://github.com/rozwader)

## 2.12.1 (2026-11-23)

### Fixes

- Fix auto-hide functionality by [LynithDev](https://github.com/LynithDev)
- Picking categories now filters CurseForge search results by [Wyvest](https://github.com/Wyvest)
- Scrolling between Home and Versions with a macOS touchpad now settles when you lift your finger, instead of the fling dragging the page or scrolling the versions list by [LynithDev](https://github.com/LynithDev)
- Play streaks no longer break when a session's playtime couldn't be recorded, for example after a crash by [Wyvest](https://github.com/Wyvest)
- Redesigned the bundles step in onboarding by [rozwader](https://github.com/rozwader)
- Fixed the themes step in onboarding by [rozwader](https://github.com/rozwader)
- Text on artwork, screenshots, accent buttons and the instance sidebar now follows your theme's colours instead of staying blue on custom themes by [lukalul](https://github.com/lukalul)
- Brought back the Versions button in the navbar by [rozwader](https://github.com/rozwader)
- Make the window close to background instead of closing entirely. Default only on macOS by [LynithDev](https://github.com/LynithDev)
- With 8 GB or more of memory and ZGC, the game now gives unused memory back by [Wyvest](https://github.com/Wyvest)

## 2.12.0 (2026-11-22)

### Features

- Add Oracle GraalVM as a Java runtime option by [Wyvest](https://github.com/Wyvest)
- Configure settings with `ONECLIENT_SETTING_*` environment variables by [LynithDev](https://github.com/LynithDev)
- Redesigned the auto-scroll button in live log viewers by [LynithDev](https://github.com/LynithDev)
- Show previews for supported videos in mod descriptions. by [wSmoothie](https://github.com/wSmoothie)
- Added a toggle to switch bundles between the stable and nightly channels by [LynithDev](https://github.com/LynithDev)
- Add a Nix flake to package OneClient for NixOS by [Yuna404](https://github.com/Yuna404)
- Redesigned the Appearance picker in onboarding and settings with separate Style and Theme choices, live style previews, custom themes with dark and light variants, theme import and a parallax preview by [wSmoothie](https://github.com/wSmoothie)
- Warn when the launcher folder is inside OneDrive by [LynithDev](https://github.com/LynithDev)
- Reordered wardrobe elements and added zoom to the cosmetic preview by [LynithDev](https://github.com/LynithDev)

### Fixes

- Reduced memory allocations when redacting game logs by [brxztfwf](https://github.com/brxztfwf)
- Reduce launcher refreshes when Minecraft writes live logs by [brxztfwf](https://github.com/brxztfwf)
- Redesigned how bisect tool works by [rozwader](https://github.com/rozwader)
- Added bundle picker to the onboarding by [rozwader](https://github.com/rozwader)
- Deleting a bundled mod also removes its file from the instance by [rozwader](https://github.com/rozwader)
- Fix deleting bundle mods that were never installed by [Wyvest](https://github.com/Wyvest)
- Fixed emojis that were being sent from ingame to launcher, not showing in launcher by [rozwader](https://github.com/rozwader)
- Fix Windows on ARM not downloading an ARM JDK by [Wyvest](https://github.com/Wyvest)
- Home now scrolls straight down into your versions, replacing the separate Versions tab by [wSmoothie](https://github.com/wSmoothie)
- Reduced launcher background work when parallax is idle by [brxztfwf](https://github.com/brxztfwf)
- Improved the launcher info shown at the top of the game output log by [LynithDev](https://github.com/LynithDev)
- Warn before launching with Java 22 or newer on macOS 10.x by [LynithDev](https://github.com/LynithDev)
- Keep live game log search responsive as new lines arrive by [brxztfwf](https://github.com/brxztfwf)
- Redesigned migration in clusters (it was misleading) by [rozwader](https://github.com/rozwader)
- Fixed mod copies modal colliding with other modals, added "X" button by [rozwader](https://github.com/rozwader)
- Added outside click detection for screenshot viewer by [rozwader](https://github.com/rozwader)
- Special chats now show their cooldowns by [rozwader](https://github.com/rozwader)
- Removed url confirmation from update toast by [rozwader](https://github.com/rozwader)
- "View in folder" opens the instance's folder instead of the package cache by [rozwader](https://github.com/rozwader)
- Wait for the launcher to close before installing an update on Windows by [Wyvest](https://github.com/Wyvest)
- Added a setting to force the Windows integrated GPU window frame fix on or off by [LynithDev](https://github.com/LynithDev)

## 2.11.0 (2026-11-15)

### Features

- Added a Copy Mod Files instance setting for mods that don't work when linked from the shared cache by [TheBi11iona1re](https://github.com/TheBi11iona1re)

### Fixes

- Fixed Java runtimes installing corrupted when two installs overlap or the PC shuts down mid-install by [LynithDev](https://github.com/LynithDev)
- Bundle mods show in the All tab again after migrating an instance or unticking mods during onboarding by [Wyvest](https://github.com/Wyvest)
- Added a button in runtime row in cluster settings to navigate to java installation page by [rozwader](https://github.com/rozwader)
- Censored your computer username in game logs by [LynithDev](https://github.com/LynithDev)
- Fixed the launcher crashing when it regained focus with a chat open, and the game options editor showing an untranslated label
- Added checking single mods for updates (not bundled ones). You can also check couple mods by selecting them together by [rozwader](https://github.com/rozwader)
- Brought back colors on mod cards in cluster view by [rozwader](https://github.com/rozwader)
- Fixed an empty fabric_loader_dependencies.json stopping Fabric from starting by [LynithDev](https://github.com/LynithDev)
- Sped up mod downloads on slow or unstable connections by giving each file its own connection and splitting large files into parallel parts by [Wyvest](https://github.com/Wyvest)
- Added improve by oneclient option for modpacks imported from a file by [rozwader](https://github.com/rozwader)
- The launcher log now starts with the OneClient version by [junapur](https://github.com/junapur)
- Added ability to edit options.txt in launcher by [rozwader](https://github.com/rozwader)
- Added options (mods, textures and shaders) while exporting a cluster by [rozwader](https://github.com/rozwader)
- On 1.8.9, a bundled mod now takes over from an older copy you installed yourself by [saadndm](https://github.com/saadndm)
- Added ability to pick bundled mods in new instance creator by [rozwader](https://github.com/rozwader)
- Properly scale the launcher's menu bar icon on MacOS by [simply-sunny](https://github.com/simply-sunny)
- Revamped the share cluster dialog with options to exclude files and export playtime stats by [rozwader](https://github.com/rozwader)
- Fixed the share dialog settings list being squashed and the files dialog showing contradictory text when nothing is packed by [rozwader](https://github.com/rozwader)
- Fixed deleting an instance wiping resource packs and shaders still used by instances sharing its folder by [Wyvest](https://github.com/Wyvest)
- Added thread dump button in logs view by [rozwader](https://github.com/rozwader)
- Tooltips no longer pop back up over a dialog their button just opened
- Verify download checksums before replacing the existing file by [LynithDev](https://github.com/LynithDev)

## 2.10.2 (2026-11-12)

### Fixes

- Fixed dismissing a context menu also selecting the right-clicked item by [LynithDev](https://github.com/LynithDev)
- The selection outline no longer cuts through the badges on grid view cards by [center2055](https://github.com/center2055)
- Added migrating from a cluster to a new instance by [rozwader](https://github.com/rozwader)
- Fixed notifications staying open behind the social panel after clicking Open chat by [junapur](https://github.com/junapur)
- Added overrides option in browser by [rozwader](https://github.com/rozwader)
- Fixed wardrobe view not scaling up on maximized window by [rozwader](https://github.com/rozwader)
- Groups can be renamed, Special Chat recipients get a separate Special tab, and context menus have a drop shadow by [LynithDev](https://github.com/LynithDev)
- Fixed right click menus and dialogs in the social panel being drawn behind its contents by [junapur](https://github.com/junapur)
- Social menu now uses the paginated v1 friends, requests, blocked and groups endpoints by [LynithDev](https://github.com/LynithDev)
- Modpacks with partial ZIP64 extra fields no longer fail with "failed to parse a binary header" by [LynithDev](https://github.com/LynithDev)

## 2.10.1 (2026-11-11)

### Fixes

- Allowed special characters for naming clusters by [rozwader](https://github.com/rozwader)
- Fixed contrast on some components by [rozwader](https://github.com/rozwader)
- Fixed folders not being recognized as resourcepacks by [rozwader](https://github.com/rozwader)
- Added upload to mclogs button in crash UI by [rozwader](https://github.com/rozwader)
- Moved Sharing and Content to the 2nd and 3rd sections of cluster settings by [junapur](https://github.com/junapur)
- Changed the topbar design in social window by [rozwader](https://github.com/rozwader)

## 2.10.0 (2026-11-08)

### Features

- Added ability to add custom shared directories for clusters
- Added translations into the client by [rozwader](https://github.com/rozwader)
- Added a Help menu to the macOS menu bar by [tunaseckin](https://github.com/tunaseckin)
- Share instances with a code and sync them across your computers by [Deftu](https://github.com/Deftu)
- Added social and party features to the launcher by [rozwader](https://github.com/rozwader)
- The content list can be sorted by date added or by recently updated by [tunaseckin](https://github.com/tunaseckin)

- Themes match OneConfig and can be customised by [LynithDev](https://github.com/LynithDev)

### Fixes

- Fixed the launcher going black on Windows with AMD iGPUs by [LynithDev](https://github.com/LynithDev)
- Cached browser results no longer blink when switching pages by [junapur](https://github.com/junapur)
- The browser now has tabs for mods, textures, shaders, datapacks, and modpacks instead of a dropdown by [junapur](https://github.com/junapur)
- A bundle catalog with an archive that failed to download no longer gets published halfway by [Wyvest](https://github.com/Wyvest)
- A bundle's package now takes over from an older copy you installed yourself by [LynithDev](https://github.com/LynithDev)
- Adding a mod no longer reports a dependency as missing when a bundle already ships it, like Fabric Language Kotlin on 1.8.9 by [tunaseckin](https://github.com/tunaseckin)
- Censored the signed-in username in the game log by [LynithDev](https://github.com/LynithDev)
- Fixed cosmetic previews in the wardrobe being off-center by [junapur](https://github.com/junapur)
- Every setup step now has a colorful illustration that matches the welcome screen by [LynithDev](https://github.com/LynithDev)
- The content list toolbar drops the Select button, and category tabs no longer have a scrollbar drawn over them by [LynithDev](https://github.com/LynithDev)
- Open the game output log by default on the logs page by [LynithDev](https://github.com/LynithDev)
- Added "Disable anyway" when trying to disable a dependency, it only disables the dependency without disabling all of its mods by [rozwader](https://github.com/rozwader)
- Added an option in launcher settings to not show live log when lauching a cluster by [rozwader](https://github.com/rozwader)
- The duplicate mods sheet marks which copy is Loaded, dims the Skipped ones, and shows the date and time each was added
- Package galleries show small previews right away and no longer download the same image twice, and screenshot thumbnails stay loaded when coming back to the page by [LynithDev](https://github.com/LynithDev)
- Fix the Flatpak publish workflow failing to upload the bundle to the release by [LynithDev](https://github.com/LynithDev)
- Update Freya to 0.5.0 by [LynithDev](https://github.com/LynithDev)
- Launch the game with a UTF-8 locale on Linux so non-ASCII text and paths work regardless of the system locale by [LynithDev](https://github.com/LynithDev)
- Fixed the opengl/vulkan dropdown overriding the graphic backend picked in game, it now reads and writes options.txt directly by [LynithDev](https://github.com/LynithDev)
- The Minecraft theme's pixel icons are redrawn by hand so they line up and stay symmetrical by [LynithDev](https://github.com/LynithDev)
- Fixed horizontal scrollbar in logs view being hard to click by [rozwader](https://github.com/rozwader)
- Show native JVM crash logs (hs_err_pid) under crash reports by [LynithDev](https://github.com/LynithDev)
- When users tries to download new java runtime, the jdk's he already has are flagged as "Installed" by [rozwader](https://github.com/rozwader)
- Updates no longer bring back a desktop shortcut you deleted on Windows by [tunaseckin](https://github.com/tunaseckin)
- Added a language picker to onboarding and the settings, listing the community translations by [rozwader](https://github.com/rozwader)
- The launcher stays responsive while it checks game files before a launch by [tunaseckin](https://github.com/tunaseckin)
- Fixed folders opening in a terminal and Minecraft failing to open folders from the AppImage on Linux by [LynithDev](https://github.com/LynithDev)
- The Linux tray icon no longer needs GTK or libappindicator by [LynithDev](https://github.com/LynithDev)
- Fixed loader update modal button order by [rozwader](https://github.com/rozwader)
- Fixed long log names overlapping the dropdown arrow by [junapur](https://github.com/junapur)
- Added manual update button in cluster settings
- Added option to truncate the log it the middle if user wants to export it to mclogs, as well as keeping just the beginning by [rozwader](https://github.com/rozwader)
- A mod that is installed both from a bundle and as your own copy now shows as one entry, with a "copies" button to manage each copy separately by [LynithDev](https://github.com/LynithDev)
- The Minecraft themes use pixel-art icons, and custom themes can turn them on in the theme editor by [LynithDev](https://github.com/LynithDev)
- Made small text larger in the Minecraft themes by [LynithDev](https://github.com/LynithDev)
- The Minecraft theme centres its text properly, spaces icons in buttons evenly, and uses a pixel-art logo with the name in the bold Minecraft font by [LynithDev](https://github.com/LynithDev)
- Added mojang as a jdk provider by [rozwader](https://github.com/rozwader)
- Added new cluster picker instead of dropdowns by [rozwader](https://github.com/rozwader)
- Removed radio buttons from category rows in new instance creator
- Setup now has an Appearance step where you can pick a theme, and theme cards show their names by [LynithDev](https://github.com/LynithDev)
- The setup screens show the OneClient logo icon next to the name again by [LynithDev](https://github.com/LynithDev)
- Cleared the window to opaque black instead of transparent by [LynithDev](https://github.com/LynithDev)
- Added Ctrl+Shift+O (Cmd+Shift+O on macOS) to open the logs folder by [LynithDev](https://github.com/LynithDev)
- Package names and icons show from the local cache right away instead of waiting on Modrinth and CurseForge by [LynithDev](https://github.com/LynithDev)
- The Minecraft theme's Appearance icon is now a recognisable paintbrush by [LynithDev](https://github.com/LynithDev)
- Minecraft-theme pixel icons stay crisp at fractional display scaling like 125% by [LynithDev](https://github.com/LynithDev)
- Made polyplus 'turn off' warning show only once, if a player still disables it
- Prerelease versions now sort below their release when checking dependency ranges by [Wyvest](https://github.com/Wyvest)
- Added server and client side filters for mods in browser by [rozwader](https://github.com/rozwader)
- Reset only the settings that fail to parse instead of the whole file by [LynithDev](https://github.com/LynithDev)
- Minecraft taking too long to close is now explained instead of shown as an unknown crash by [tunaseckin](https://github.com/tunaseckin)
- Lists no longer re-render on every frame of a page or tab transition by [LynithDev](https://github.com/LynithDev)
- Scrolling with a mouse wheel is now smooth everywhere in the launcher by [LynithDev](https://github.com/LynithDev)
- Social and party views now follow the active theme's corners, text size and icons by [rozwader](https://github.com/rozwader)
- Social sidebar now uses the same popup chrome and backdrop as the control center by [rozwader](https://github.com/rozwader)
- Saving a custom theme no longer pauses the launcher while the file is written by [LynithDev](https://github.com/LynithDev)
- Every light/dark theme pair now gets its own System option, theme cards have a menu to duplicate, export, and delete custom themes, and the control center has a dark mode toggle by [LynithDev](https://github.com/LynithDev)
- Instance sharing and cloud sync screens can be translated by [Deftu](https://github.com/Deftu)
- Fixed mods published on CurseForge being flagged as unpublished when importing a modpack by [rozwader](https://github.com/rozwader)
- Added version and loader info when exporting the clusters list of mods by [rozwader](https://github.com/rozwader)
- Added version + loader info on home page for OneClient clusters by [rozwader](https://github.com/rozwader)
- Fixed wardrobe card border hidden behind the bottom button by [junapur](https://github.com/junapur)
- Fixed the wardrobe crashing when switching between sections by [junapur](https://github.com/junapur)
- Show a loading spinner on the wardrobe page and fade it in once loaded by [LynithDev](https://github.com/LynithDev)
- Right-clicking a wardrobe item opens its menu by [LynithDev](https://github.com/LynithDev)
- Fix changing your skin from the wardrobe, which Minecraft had started rejecting with a sign-in error by [LynithDev](https://github.com/LynithDev)
- Added warning when user is about to import a modpack/cluster that shows if there are any mods not published by Modrinth/CurseForge by [rozwader](https://github.com/rozwader)
- The first setup screen now greets you with a simple animated welcome, and the rest of the screen fades in after it by [LynithDev](https://github.com/LynithDev)

## 2.9.0 (2026-10-25)

### Features

- Added themes by [ghost](https://github.com/ghost)
- Dedicated-folder clusters now keep their own resource packs and shaders instead of sharing the global ones by [Wyvest](https://github.com/Wyvest)
- Fabric Loader now auto updates on OneClient clusters and asks before updating custom and modpack clusters by [LynithDev](https://github.com/LynithDev)
- Added a Flatpak bundle to every release by [LynithDev](https://github.com/LynithDev)
- Added minecraft crash handling in launcher
- Added an ability to export your OneClient clusters, compatible with other launchers too
- Added syncing up dedicated clusters with shared directory data (settings, worlds, config etc.) by [rozwader](https://github.com/rozwader)
- Added thanos mod for troubleshotting cluster mods (binary search)
- Added the Wardrobe, where you can equip Poly+ cosmetics, change your Minecraft cape, save outfits and skins, and buy cosmetics by [Deftu](https://github.com/Deftu)
- The wardrobe preview shows Poly+ cosmetics and plays emotes on a new 3D player renderer by [LynithDev](https://github.com/LynithDev)
- The wardrobe lets you pick the particle color of your aura, and the 3D preview shows it by [LynithDev](https://github.com/LynithDev)

- Clusters can import modpacks

- Added importing instances from other launchers, such as: Modrinth App and Prism Launcher

### Fixes

- Added organizations showing up in mods pages in browser by [rozwader](https://github.com/rozwader)
- Fixed the browser replaying its page animation and losing the picked cluster when switching cluster or type by [rozwader](https://github.com/rozwader)
- Bundle updates download the largest files first so they finish sooner by [tunaseckin](https://github.com/tunaseckin)
- Fixed launching with half-updated bundle mods: bundle content is now fully downloaded before any of it is swapped in, so a failed or offline download keeps the current mods and still launches, and a failure while swapping is retried once and stops the launch if it still fails by [Wyvest](https://github.com/Wyvest)
- Added warning when a user is trying to install a different version of already bundled mod
- Added a "Deleted" tab in mods list, where deleted bundled mods are stored by [rozwader](https://github.com/rozwader)
- Game logs also hide the session ID Minecraft prints on startup by [lunaynx](https://github.com/lunaynx)
- Added changelog button for mods in the update modal by [rozwader](https://github.com/rozwader)
- Added dependency checking when turning off a mod
- The create dialog shows the Java version a game version actually launches with by [tunaseckin](https://github.com/tunaseckin)
- Disabled ability to search CurseForge on Orinthe clusters (CurseForge doesn't provide Orinthe compatible mods) by [rozwader](https://github.com/rozwader)
- Fixed mods auto enabling (after being disabled) when added from declined bundles (eg. skyblock bundle) by [rozwader](https://github.com/rozwader)
- Switching an instance to a dedicated folder offers to bring its shared worlds and settings along by [tunaseckin](https://github.com/tunaseckin)
- Added option to choose from dedicated and shared dir while creating OneClient cluster instance by [rozwader](https://github.com/rozwader)
- Fixed a test that depended on JSON key order by [tunaseckin](https://github.com/tunaseckin)
- Fixed too long names overflowing in the drag and drop window by [rozwader](https://github.com/rozwader)
- Added `ONECLIENT_DISABLE_JAVA_AUTOINSTALL` and `ONECLIENT_LAUNCHER_EXE` environment overrides for packagers by [saadndm](https://github.com/saadndm)
- Added ability to export clusters list of mods to clipboard
- Fixed filters resetting when you change a tab in cluster view by [rozwader](https://github.com/rozwader)
- Stopping a game from the launcher lets it save and close before forcing it to quit on macOS and Linux by [tunaseckin](https://github.com/tunaseckin)
- Added hidden packages filter turning on when user searches packages thru searchbar, by [rozwader](https://github.com/rozwader)
- Fixed a black bar at the top and offset content on Windows with Intel integrated graphics by [LynithDev](https://github.com/LynithDev)
- Fixed resource packs and shaders edited in the file explorer being overwritten with the original on launch by [Wyvest](https://github.com/Wyvest)
- Fixed opening folders and links in external programs on Linux by [LynithDev](https://github.com/LynithDev)
- Added ctrl + f shortcut for focusing the searchbar in logs and live log views by [rozwader](https://github.com/rozwader)
- Fixed sort by not applying to OneClient versions in the instance list by [rozwader](https://github.com/rozwader)
- Added open link button for new OneClient version toasts by [rozwader](https://github.com/rozwader)
- Added a button for opening logs from launcher by [rozwader](https://github.com/rozwader)
- Added a dropdown for opengl/vulkan graphic backend in cluster with version 26.2 and above by [rozwader](https://github.com/rozwader)
- Added a Select button to the content list for enabling, disabling or deleting several items at once by [Wyvest](https://github.com/Wyvest)
- Fixed the color picker and dropdowns opening outside the window on high-DPI displays by [LynithDev](https://github.com/LynithDev)
- Changed the order of settings in cluster settings by [rozwader](https://github.com/rozwader)
- Desktop shortcuts for modpack clusters now use the modpack's icon by [LynithDev](https://github.com/LynithDev)
- Fixed text wrapping up weirdly in the new instance creator by [rozwader](https://github.com/rozwader)
- Added the native shadow, border and rounded corners to the window on Windows by [LynithDev](https://github.com/LynithDev)

- Added a cluster reset button, that resets cluster back to it's factory settings: mods, config, packages.

- Keep Microsoft accounts signed in across token renewals by [chivenant](https://github.com/chivenant)

## 2.8.0 (2026-10-09)

### Features

- Added safe multiple minecraft instances launching, only dedicated clusters tho by [rozwader](https://github.com/rozwader)

### Fixes

- Added better informations about errors from mclogs. by [rozwader](https://github.com/rozwader)
- Added status bar showing up if a player is logged out or he has a stale refresh token by [rozwader](https://github.com/rozwader)
- Added a filter for choosing modpack loaders by [rozwader](https://github.com/rozwader)
- SkyBlock content installed without asking is removed from 26.3 clusters once, and turning an optional bundle down removes its mods
- Fixed shield.io badges not rendering properly in markdown viewers by [rozwader](https://github.com/rozwader)

## 2.7.0 (2026-10-05)

### Features

- Code blocks are selectable, and the open link confirmation has a copy button by [LynithDev](https://github.com/LynithDev)
- Game settings have a Game Arguments field for passing extra arguments to Minecraft, globally or per cluster by [Wyvest](https://github.com/Wyvest)
- Game logs hide account tokens, and the game output starts with the launch command ready to paste into a terminal by [LynithDev](https://github.com/LynithDev)
- GitHub hosted mods have a "View in browser" option that opens their repository by [LynithDev](https://github.com/LynithDev)
- The changelog page now shows each GitHub release's notes by [LynithDev](https://github.com/LynithDev)
- The mods folder now syncs with the launcher: jars added, renamed or replaced by hand show up in the Mods list, and jars deleted by hand are switched off instead of being put back by [Wyvest](https://github.com/Wyvest)

- Choose which GPU the game renders on by [LynithDev](https://github.com/LynithDev)

### Fixes

- Icons show on Linux systems with a comma decimal locale by [LynithDev](https://github.com/LynithDev)
- The "Uploaded to mclo.gs" notification no longer repeats when switching back to the Logs tab by [LynithDev](https://github.com/LynithDev)
- Open folder and open in browser work again on Linux by [LynithDev](https://github.com/LynithDev)
- Optional bundles are now offered before the first launch of every new version instead of being installed or skipped silently by [Wyvest](https://github.com/Wyvest)
- System information in the settings sidebar shows a tooltip explaining it can be clicked to copy by [LynithDev](https://github.com/LynithDev)
