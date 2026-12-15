-- The OS (`std::env::consts::OS`) that last saved the profile. A shared data
-- folder can be opened from another OS, where the hook commands and launch
-- environment saved here would not run.
ALTER TABLE setting_profiles ADD COLUMN saved_on_os TEXT;
