-- Seeds ~50k entries / 4 users / 8 accounts / 40 categories / 20 tags for the EXPLAIN gate (scratch DB only).
SELECT setseed(0.42);
INSERT INTO app_user (id,email,password_hash) SELECT ('00000000-0000-0000-0000-00000000000'||i)::uuid, 'u'||i||'@x.io','x' FROM generate_series(1,4) i;
INSERT INTO account (id,owner_id,name,currency) SELECT ('10000000-0000-0000-0000-0000000000'||lpad(i::text,2,'0'))::uuid, ('00000000-0000-0000-0000-00000000000'||((i-1)/2+1))::uuid,'acc'||i,'CRC' FROM generate_series(1,8) i;
INSERT INTO account_share (account_id,user_id,permission) VALUES
 ('10000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002','view'),
 ('10000000-0000-0000-0000-000000000002','00000000-0000-0000-0000-000000000002','edit'),
 ('10000000-0000-0000-0000-000000000003','00000000-0000-0000-0000-000000000002','view'),
 ('10000000-0000-0000-0000-000000000005','00000000-0000-0000-0000-000000000001','edit');
INSERT INTO category (owner_id,name,kind) SELECT ('00000000-0000-0000-0000-00000000000'||u)::uuid,'cat'||c, CASE WHEN c<=8 THEN 'expense' ELSE 'income' END FROM generate_series(1,4) u, generate_series(1,10) c;
INSERT INTO tag (owner_id,name) SELECT ('00000000-0000-0000-0000-00000000000'||u)::uuid,'tag'||t FROM generate_series(1,4) u, generate_series(1,5) t;
CREATE TEMP TABLE acc AS SELECT a.id, a.owner_id, row_number() over () n FROM account a;
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,category_id,created_by)
SELECT a.id, 'expense', -(1+floor(random()*50000)), 'CRC', timestamptz '2026-01-01' + random()*interval '365 days',
       (SELECT c.id FROM category c WHERE c.owner_id=a.owner_id AND c.kind='expense' ORDER BY c.name OFFSET (g % 8) LIMIT 1), a.owner_id
FROM generate_series(1,50000) g JOIN acc a ON a.n = 1 + (g % 8);
INSERT INTO entry_tag SELECT e.id, (SELECT t.id FROM tag t JOIN account a ON a.owner_id=t.owner_id WHERE a.id=e.account_id ORDER BY t.name OFFSET (abs(hashtext(e.id::text)) % 5) LIMIT 1)
FROM entry e WHERE random() < 0.3;
ANALYZE;
SELECT count(*) entries, (SELECT count(*) FROM entry_tag) tags FROM entry;
