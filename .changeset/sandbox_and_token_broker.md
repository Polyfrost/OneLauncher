---
default: major
---

# Games now run sandboxed and never see your Minecraft token

Every instance runs in a sandbox that can only see its own folder, so a malicious mod can no longer read your browser passwords, Discord, wallets or other launchers. The game gets a stand-in token: OneClient answers its account requests itself and blocks any attempt to rename your account or change its skin. Servers running on your own computer, such as a browser's debugging port, are out of reach too unless you allow them: on Linux this needs passt (pasta) installed, and the protection badge says when it isn't. Mods that sign in with your account, as Essential does for friends and cosmetics, ask you once each, and OneClient asks before the game signs in to a second server while still on one. Mods that match no file on Modrinth or CurseForge are flagged in the instance's Security tab. You can turn the sandbox off per instance in its Security settings; an instance with it off needs its own game folder if sandboxed instances have used the shared one, so their mods can't leave code there for it to run.
