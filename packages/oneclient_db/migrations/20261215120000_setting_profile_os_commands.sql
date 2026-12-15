-- Hook commands and the launch environment only run on the OS that saved them,
-- so a data folder shared between OSes keeps one row per OS
-- (`std::env::consts::OS`). A profile without a row for this OS falls back to
-- the columns in `setting_profiles`.
CREATE TABLE setting_profile_os_commands (
    profile_name TEXT NOT NULL,
    os TEXT NOT NULL,
    hook_pre TEXT,
    hook_wrapper TEXT,
    hook_post TEXT,
    launch_env TEXT,
    PRIMARY KEY (profile_name, os),
    FOREIGN KEY (profile_name) REFERENCES setting_profiles (name) ON DELETE CASCADE ON UPDATE CASCADE
);
