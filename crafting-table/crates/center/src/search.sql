WITH candidates AS (
    SELECT 'chat' AS kind,j.id,j.project,j.conversation,j.prompt AS title,j.message AS contents,
           NULL AS material,NULL AS sha,(a.id IS NOT NULL) AS archived,j.created
    FROM jobs j LEFT JOIN conversation_archives a ON a.id=j.conversation
    WHERE j.kind='chat' AND (?2 IS NULL OR j.project=?2)
    UNION ALL
    SELECT 'material',m.id,m.project,NULL,m.name,m.extracted,m.id,m.sha,0,m.created
    FROM materials m WHERE m.status='active' AND (?2 IS NULL OR m.project=?2)
    UNION ALL
    SELECT 'notice',n.id,w.project,NULL,w.phrase || ' · ' || n.name,n.excerpt,n.material,n.sha,n.archived,n.created
    FROM dot_notices n JOIN project_watches w ON w.id=n.watch
    WHERE ?2 IS NULL OR w.project=?2
), positioned AS (
    SELECT *,instr(lower(title),lower(?1)) AS title_hit,instr(lower(contents),lower(?1)) AS content_hit
    FROM candidates
)
SELECT kind,id,project,conversation,substr(title,1,200),
       CASE WHEN title_hit>0 THEN substr(title,max(1,title_hit-80),length(?1)+160)
            ELSE substr(contents,max(1,content_hit-80),length(?1)+160) END,
       material,sha,archived
FROM positioned
WHERE title_hit>0 OR content_hit>0
ORDER BY created DESC,kind,id
LIMIT ?3 OFFSET ?4;
