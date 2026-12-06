ALTER TABLE material_reads RENAME TO legacy_material_reads;
CREATE TABLE material_reads (
    job TEXT, material TEXT, name TEXT, sha TEXT, revision INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(job,material,sha,revision)
);
CREATE INDEX material_reads_by_material ON material_reads(material,job);
INSERT INTO material_reads(job,material,name,sha,revision)
    SELECT r.job,r.material,r.name,r.sha,
        coalesce((SELECT CASE WHEN count(*)=1 THEN min(v.revision) END FROM material_versions v
            WHERE v.material=r.material AND v.name=r.name AND v.sha=r.sha),0)
    FROM legacy_material_reads r;
DROP TABLE legacy_material_reads;
