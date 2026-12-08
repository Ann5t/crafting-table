WITH terms AS MATERIALIZED (
    SELECT value AS term FROM json_each(?5)
), candidates AS (
    SELECT 'chat' AS kind,j.id,CASE WHEN p.id IS NULL THEN j.project ELSE p.project END AS project,
           j.conversation,CASE WHEN j.kind='dot' AND j.prompt='' THEN '助手 · ' || substr(j.message,1,100)
               ELSE coalesce(nullif(trim(j.prompt),''),j.filename,'对话') END AS title,
           CASE WHEN j.filename IS NULL THEN j.message ELSE j.message || char(10) || j.filename || char(10) || j.input_text END AS contents,
           NULL AS material,j.input_sha AS sha,(a.id IS NOT NULL) AS archived,j.created,NULL AS revision
    FROM jobs j LEFT JOIN conversation_archives a ON a.id=j.conversation
    LEFT JOIN conversation_projects p ON p.id=j.conversation
    WHERE j.kind<>'followup' AND (?2 IS NULL OR CASE WHEN p.id IS NULL THEN j.project ELSE p.project END=?2)
    UNION ALL
    SELECT 'material',m.id,m.project,NULL,m.name,m.extracted,m.id,m.sha,0,m.created,m.revision
    FROM materials m WHERE m.status='active' AND (?2 IS NULL OR m.project=?2)
    UNION ALL
    SELECT 'notice',n.id,w.project,NULL,w.phrase || ' · ' || n.name,n.excerpt,n.material,n.sha,n.archived,n.created,NULL
    FROM dot_notices n JOIN project_watches w ON w.id=n.watch
    WHERE ?2 IS NULL OR w.project=?2
    UNION ALL
    SELECT 'artifact',j.id,CASE WHEN p.id IS NULL THEN j.project ELSE p.project END,
           j.conversation,coalesce(j.filename,j.prompt),j.message,NULL,j.result_sha256,
           (a.id IS NOT NULL),coalesce(j.touched,j.created),NULL
    FROM jobs j LEFT JOIN conversation_archives a ON a.id=j.conversation
    LEFT JOIN conversation_projects p ON p.id=j.conversation
    WHERE j.kind='pdf' AND j.status='done' AND j.pages>0
      AND (?2 IS NULL OR CASE WHEN p.id IS NULL THEN j.project ELSE p.project END=?2)
    UNION ALL
    SELECT 'decision',id,project,NULL,title,detail,NULL,NULL,0,created,NULL
    FROM project_notes WHERE ?2 IS NULL OR project=?2
), positioned AS (
    SELECT *,instr(lower(title),lower(?1)) AS title_hit,instr(lower(contents),lower(?1)) AS content_hit
    FROM candidates
), matched AS (
    SELECT *,CASE WHEN title_hit>0 OR content_hit>0 THEN 1 ELSE 0 END AS exact
    FROM positioned p
    WHERE title_hit>0 OR content_hit>0
       OR ((SELECT count(*) FROM terms)>0 AND NOT EXISTS (
           SELECT 1 FROM terms WHERE instr(lower(coalesce(p.title,'')),term)=0
                       AND instr(lower(coalesce(p.contents,'')),term)=0))
)
SELECT kind,id,project,conversation,substr(title,1,200),
       CASE
           WHEN title_hit>0 THEN substr(title,max(1,title_hit-80),length(?1)+160)
           WHEN content_hit>0 THEN substr(contents,max(1,content_hit-80),length(?1)+160)
           ELSE coalesce(
               (SELECT substr(contents,max(1,min(nullif(instr(lower(contents),term),0))-80),240) FROM terms),
               (SELECT substr(title,max(1,min(nullif(instr(lower(title),term),0))-80),240) FROM terms)
           )
       END,
       material,sha,archived,revision
FROM matched
ORDER BY exact DESC,created DESC,kind,id
LIMIT ?3 OFFSET ?4;
