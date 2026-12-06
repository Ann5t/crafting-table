ALTER TABLE material_versions ADD COLUMN extracted TEXT NOT NULL DEFAULT '';
UPDATE material_versions AS v SET extracted=(SELECT m.extracted FROM materials m WHERE m.id=v.material)
    WHERE EXISTS(SELECT 1 FROM materials m WHERE m.id=v.material AND m.sha=v.sha AND m.status<>'purged');
DROP TRIGGER IF EXISTS version_on_material_insert;
DROP TRIGGER IF EXISTS version_on_material_change;
CREATE TRIGGER version_on_material_insert AFTER INSERT ON materials WHEN NEW.status='active'
BEGIN
    INSERT INTO material_versions(material,revision,project,name,sha,bytes,actor,created,legacy,extracted)
    VALUES(NEW.id,NEW.revision,NEW.project,NEW.name,NEW.sha,NEW.bytes,NEW.actor,NEW.created,NEW.body,NEW.extracted);
END;
CREATE TRIGGER version_on_material_change AFTER UPDATE ON materials
WHEN NEW.status='active' AND OLD.revision<>NEW.revision
BEGIN
    INSERT INTO material_versions(material,revision,project,name,sha,bytes,actor,created,legacy,extracted)
    VALUES(NEW.id,NEW.revision,NEW.project,NEW.name,NEW.sha,NEW.bytes,NEW.actor,
        (julianday('now')-2440587.5)*86400.0,NEW.body,NEW.extracted);
END;
