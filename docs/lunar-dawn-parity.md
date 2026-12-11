# Lunar and Dawn to OneClient parity

What a Lunar Client or Dawn Client user gets after importing their settings into OneClient, and what is still missing. Checked against a real Lunar profile ("Main Latest") and Dawn profile ("default") on Minecraft 26.2.

- **Matches** means the listed behaviour is present in the imported files.
- **Matches (in game)** means the listed behaviour was also checked in a running game.
- **Partial** means the import carries some settings over.
- **Unmapped** means the importer leaves the feature's settings untouched.

## How HUD sizes are converted

Lunar uses 2 screen pixels per HUD unit, or 4 when Minecraft's effective GUI scale is above 4. Auto picks the largest integer scale that leaves room for at least 320 × 240 GUI pixels. An explicit setting is capped at that scale. The importer then applies Minecraft's adjustment for forced Unicode fonts. It uses the window size or fullscreen resolution recorded in `options.txt`, with 1920 × 1080 as the fallback.

The importer writes `useGuiScale: false`, sets `fixedGuiScale` to 2 or 4, and keeps Lunar's element scale in `customScale`. It converts position offsets to GUI pixels using the ratio of the HUD unit to the effective GUI scale.

Measured on hoplite.gg at GUI scale 3, 1920×1080: the scoreboard title is 0.40 of the hotbar width in OneClient and 0.38–0.40 in Lunar. Before the fix it was 0.59 (1.5 times too big).

## Lunar

| Lunar mod | OneClient mod | Status | Notes |
|---|---|---|---|
| Scoreboard | VanillaHUD scoreboard | Matches (in game) | Size and position converted. Background measured at 31% black, the same as Lunar's `0x50`. |
| Tab list (Lunar mod off) | VanillaHUD tab list | Matches (in game) | Hold to open, no slide animation, ping bars, flat heads and vanilla colours (50% black background). |
| Tab list (Lunar mod on) | VanillaHUD tab list | Partial | Header, footer, colours, heads, ping display and self sorting carry over. Hiding pings above 500 ms is unmapped. |
| Toggle Sprint + HUD | PolySprint, Minecraft sprint and sneak options | Partial | The HUD was checked in game with brackets and no box padding. Lunar's sneak key override is unmapped. |
| Armor Status | EvergreenHUD Armor | Partial | Size, held-item visibility and durability display carry over. No spacing or off-hand slot. Protection readout is unmapped. |
| Potion Effects | EvergreenHUD Potions | Partial | Size and position converted. Blink, hide-permanent and colour-by-effect not carried. |
| Boss Bar | VanillaHUD boss bar | Matches | Size and position converted. |
| Zoom | PolyZoom (1.8.9), Zoomify | Matches | Scroll zoom, cinematic camera and zoom key carry over. The enable switch uses PolyZoom's setting or OneConfig's Zoomify toggle. |
| Menu Blur | Blur+ and Minecraft | Partial | When Lunar's blur is off, the import disables container blur and the gradient, sets fades to 1 ms and clears the menu blur strength. Custom strengths and fades are unmapped. |
| Pause menu | PolyPlus pause menu | Matches | Open animation off. |
| Chat | Chatting, ChatTweaks and Minecraft | Partial | Stacking, smooth chat and background opacity carry over. Tabs, heads and Lunar's animation speed are unmapped. |
| Hurt Cam | BetterHurtCam (1.8.9), ShakeTweaks | Matches | The hurt shake switch carries over. |
| 1.7 Visuals | OverflowAnimations | Partial | Enables OverflowAnimations as a whole when any Lunar legacy animation is enabled. Individual animation switches are unmapped. |
| Motion Blur | PolyBlur | Matches | Enable switch and blur strength carry over. |
| Auto Text | AutoText | Matches | Macro text, keys and modifiers carry over. |
| Nick Hider | SimpleNickHider | Unmapped | OneClient's own enable state and settings remain in effect. |
| Sound Changer | SoundTweaks | Unmapped | OneClient's own enable state and settings remain in effect. |
| Titles | VanillaHUD | Unmapped | Lunar's Titles preferences are left out. |
| Lighting | PolyFullBright config | Partial | Import writes the Fullbright switch. The toggle key and Gamma Utils settings are unmapped. |
| Saturation | AppleSkin, EvergreenHUD Saturation | Partial | Tooltip visibility and the combined hunger and saturation preview carry over. The saturation HUD is imported separately. |
| Item Physics | ItemPhysicLiteConfig, O-ItemPhysicLite (1.8.9) | Matches | Enable switch carries over. The 1.8.9 config takes the preference from the profile that opens first. |
| Custom Skies | Skyboxify | Matches | Enable switch carries over. |
| Main menu style, auras, cloth capes (general.json) | PolyPlus menu and cosmetics, WaveyCapes | Matches | |
| Shields | ShieldStatus | Matches | Colour transition carried. |
| Overlay Mod (fire and shield height) | OverlayTweaks | Unmapped | The importer leaves OverlayTweaks settings untouched. |
| Fog | Sodium Extra | Partial | The import disables atmospheric terrain fog when Lunar's atmospheric density is zero. Other fog settings are unmapped. |
| Particle Changer, 3D Skins | OverflowParticles, 3D Skin Layers | Matches | First-person particle hiding and the 3D skin choice carry over. The import updates the skin-layer config and the profile's mod toggle. |
| TNT Countdown | Countdown | Partial | Enable switch carries over. Bedwars adjustment is unmapped. |
| Screenshot | ScreenCapper | Unmapped | The importer leaves ScreenCapper settings, including auto-copy, untouched. |
| Crosshair | PolyCrosshair | Partial | Enable switch, simple cross and supported custom drawings carry over. Other crosshair modes are unmapped. |
| Freelook, Time, Block Outline | Freelook, PolyTime, Custom Block Highlight | Partial | The import carries the Freelook key, time of day, and block outline colour, width and fill. |
| FOV, Hitbox, Hit Color, Glint, Weather, Nametag | FOV Changer, PolyHitbox, DamageTint, GlintColorizer, PolyWeather, PolyNametag | Partial | Enable switches and own-name visibility carry over. Other settings, including target FOV, colours and weather type, are unmapped. |
| FPS, CPS, Keystrokes, Clock, Memory, Coordinates, Direction, Ping, Playtime, Combo, Reach, Server Address, Day Counter, Item Counter, Item Tracker, Momentum | EvergreenHUD | Partial | Enabled HUDs carry over with converted size and position. The importer fills in supported appearance options and leaves item filters and biome labels unmapped. |

### Additional Lunar mods without an import mapping

- Custom F3 display panels
- Replay Mod
- WorldEdit CUI
- Minimap and Waypoints (wWaypoints exists but is not mapped)
- Markers
- Cooldowns
- Hypixel mods (auto tip, quick play and friends)
- Pack Display and Pack Organizer
- Totem Counter and Potion Counter
- Snaplook
- Horse Stats, Mob Size, Height Limit, Light Overlay
- Kill Sounds, Knockback Trainer
- Radio, Rewind, Mumble Link
- Shiny Pots, Shulker Preview, Item Customizer
- Sticky Notes, Stopwatch, Team View, Tier Tagger, PvP Info, View Angles, WAILA
- SkyBlock mods, Speclook

### OneClient extras that Lunar does not have

The importer leaves the settings of Loot Beams, Mount Opacity, Uku's Armor HUD, Detail Armor Bar effects, Effect Timer Plus, Status Effect Bars, Smooth Scrolling, Tooltip Scroll, Better Screens and Gnetum untouched.

## Dawn

| Dawn mod | OneClient mod | Status | Notes |
|---|---|---|---|
| Tab list | VanillaHUD tab list | Matches | No slide animation. Row and background colours and toggle mode carry over. |
| Armor Status | EvergreenHUD Armor | Matches | Spacing, held-item visibility, off-hand visibility and durability display carry over. |
| Potion Effects | EvergreenHUD Potions | Partial | Vanilla icon visibility, alignment and icon blink carry over. Hiding effects in inventory is unmapped. |
| FPS and other fixed-size boxes | EvergreenHUD, PolySprint | Matches | Fixed box width and height carry over. |
| Toggle Sprint | PolySprint | Matches | Dawn's wording carried. |
| Scoreboard | VanillaHUD scoreboard | Matches | Title background and score visibility carry over. |
| Boss Bar | VanillaHUD boss bar | Matches | HUD visibility, size and position carry over. |
| Custom Chat | Chatting, ChatTweaks | Partial | Smooth chat and its speed carry over. Compact chat is disabled. Input bar and avatars are unmapped. |
| Animations | BetterHurtCam (1.8.9), ShakeTweaks | Partial | Hurt shake on or off carries over. Directional tilt and nonzero shake multipliers are unmapped. |
| Brightness | PolyFullBright config | Partial | Import writes the Fullbright switch. Gamma Utils settings are unmapped. |
| Saturation, Ping | AppleSkin, EvergreenHUD | Matches | Saturation tooltip behaviour, food preview and both HUDs carry over. |
| Armor Bar, Tooltip animations, Subtitle colours, Hit direction | DetailArmorBar, Tooltip Scroll, Minecraft | Unmapped | The importer can list these when enabled in Dawn. |
| Camera distance, Attack Indicator, Horses, Item Despawn | — | Unmapped | The importer lists Attack Indicator, Horse Stats and Item Despawn Timer when enabled. Custom camera distance is also unmapped. |

Dawn's HUD scale unit has not been measured yet, so Dawn sizes are copied as they are.
