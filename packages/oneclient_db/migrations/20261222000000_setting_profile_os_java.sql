ALTER TABLE setting_profile_os_commands ADD COLUMN java_path TEXT
    REFERENCES java_versions (absolute_path) ON DELETE SET NULL;

UPDATE setting_profile_os_commands
   SET java_path = (
       SELECT p.java_path FROM setting_profiles p
        WHERE p.name = profile_name
          AND (p.java_path LIKE '%.exe') = (os = 'windows')
   );
