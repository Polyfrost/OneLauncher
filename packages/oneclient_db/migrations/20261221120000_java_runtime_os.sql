-- Which OS recorded the runtime, so installs sharing a data folder can tell
-- each other's runtimes apart. '' stays for rows whose path does not say.
ALTER TABLE `java_versions` ADD COLUMN `os` TEXT NOT NULL DEFAULT '';

UPDATE `java_versions` SET `os` = CASE
    WHEN `absolute_path` NOT LIKE '/%' THEN 'windows'
    WHEN `absolute_path` LIKE '/Users/%'
        OR `absolute_path` LIKE '/System/%'
        OR `absolute_path` LIKE '/Library/%'
        OR `absolute_path` LIKE '/opt/homebrew/%'
        OR `absolute_path` LIKE '%/Contents/Home/%' THEN 'macos'
    WHEN `absolute_path` LIKE '/home/%'
        OR `absolute_path` LIKE '/usr/lib/jvm/%' THEN 'linux'
    ELSE ''
END;
