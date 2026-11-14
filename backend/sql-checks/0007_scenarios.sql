-- Scenario check for migrations 0007 + 0008, S23+ for 0010, S27 for 0011 (migrated to 0011: run on a scratch DB
-- migrated to the latest migration, never the dev DB):
--   psql -d <scratch> -f 0007_scenarios.sql 2>&1 | sed "s/^psql:[^:]*:[0-9]*: //" | diff - 0007_scenarios.expected
-- Each "EXPECT" line says what the next statements must do; .expected is the reviewed output.
\set VERBOSITY terse
-- seed as superuser
INSERT INTO app_user (id,email,password_hash,display_name) VALUES
 ('00000000-0000-0000-0000-00000000000a','o@x.io','x','Ana'),
 ('00000000-0000-0000-0000-00000000000b','e@x.io','x','Beto'),
 ('00000000-0000-0000-0000-00000000000c','v@x.io','x','Caro'),
 ('00000000-0000-0000-0000-00000000000d','s@x.io','x','Dani');
INSERT INTO account (id,owner_id,name,currency) VALUES
 ('10000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-00000000000a','Home','CRC'),
 ('10000000-0000-0000-0000-000000000002','00000000-0000-0000-0000-00000000000b','Beto propia','CRC'),
 ('10000000-0000-0000-0000-000000000003','00000000-0000-0000-0000-00000000000a','Ana USD','USD');
INSERT INTO account_share (account_id,user_id,permission) VALUES
 ('10000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-00000000000b','edit'),
 ('10000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-00000000000c','view');
INSERT INTO category (id,owner_id,name,kind) VALUES
 ('20000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-00000000000a','Food','expense'),
 ('20000000-0000-0000-0000-000000000009','00000000-0000-0000-0000-00000000000a','Secreta','expense');
INSERT INTO tag (id,owner_id,name) VALUES ('30000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-00000000000a','super');
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,category_id,created_by) VALUES
 ('40000000-0000-0000-0000-000000000001','10000000-0000-0000-0000-000000000001','expense',-1000,'CRC',now(),'20000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-00000000000a');
INSERT INTO entry_tag VALUES ('40000000-0000-0000-0000-000000000001','30000000-0000-0000-0000-000000000001');
SET ROLE coincraft_app;
\set O '''00000000-0000-0000-0000-00000000000a'''
\set E '''00000000-0000-0000-0000-00000000000b'''
\set V '''00000000-0000-0000-0000-00000000000c'''
\set X '''00000000-0000-0000-0000-00000000000d'''
\set ACC '''10000000-0000-0000-0000-000000000001'''
\set PARENT '''40000000-0000-0000-0000-000000000001'''
\set CAT '''20000000-0000-0000-0000-000000000001'''

\echo == S1 currency mismatch: EXPECT ERROR
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,created_by) VALUES (:ACC,'expense',-1,'USD',now(),:O);
ROLLBACK;

\echo == S2 one-way pair: EXPECT ERROR at COMMIT
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,created_by) VALUES ('50000000-0000-0000-0000-000000000001',:ACC,'transfer',-5,'CRC',now(),:O);
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,transfer_pair_id,created_by) VALUES (:ACC,'transfer',5,'CRC',now(),'50000000-0000-0000-0000-000000000001',:O);
COMMIT;

\echo == S2b proper pair (insert,insert,update): EXPECT OK
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,created_by) VALUES ('50000000-0000-0000-0000-000000000011',:ACC,'transfer',-5,'CRC',now(),:O);
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,transfer_pair_id,created_by) VALUES ('50000000-0000-0000-0000-000000000012','10000000-0000-0000-0000-000000000003','transfer',1,'USD',now(),'50000000-0000-0000-0000-000000000011',:O);
UPDATE entry SET transfer_pair_id='50000000-0000-0000-0000-000000000012' WHERE id='50000000-0000-0000-0000-000000000011';
COMMIT;

\echo == S10 delete one leg: other leg SET NULL, EXPECT OK
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
DELETE FROM entry WHERE id='50000000-0000-0000-0000-000000000011';
COMMIT;
RESET ROLE; SELECT transfer_pair_id IS NULL AS other_leg_unpaired FROM entry WHERE id='50000000-0000-0000-0000-000000000012'; SET ROLE coincraft_app;
\echo == S3a split -600,-400: EXPECT OK
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,split_parent_id,category_id,created_by) VALUES
 ('60000000-0000-0000-0000-000000000001',:ACC,'expense',-600,'CRC',now(),:PARENT,:CAT,:O),
 ('60000000-0000-0000-0000-000000000002',:ACC,'expense',-400,'CRC',now(),:PARENT,:CAT,:O);
COMMIT;
\echo == S5a delete one part alone: EXPECT ERROR at COMMIT
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
DELETE FROM entry WHERE id='60000000-0000-0000-0000-000000000002';
COMMIT;
\echo == S6 change parent amount alone: EXPECT ERROR at COMMIT
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
UPDATE entry SET amount=-900 WHERE id=:PARENT;
COMMIT;
\echo == S6b change parent + parts together: EXPECT OK
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
UPDATE entry SET amount=-900 WHERE id=:PARENT;
UPDATE entry SET amount=-300 WHERE id='60000000-0000-0000-0000-000000000002';
COMMIT;
\echo == S4a nested part (part of a part): EXPECT ERROR
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,split_parent_id,created_by) VALUES (:ACC,'expense',-1,'CRC',now(),'60000000-0000-0000-0000-000000000001',:O);
ROLLBACK;
\echo == S4b income part under expense: EXPECT ERROR
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,split_parent_id,created_by) VALUES (:ACC,'income',5,'CRC',now(),:PARENT,:O);
ROLLBACK;
\echo == S12 move part to another account: EXPECT ERROR
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
UPDATE entry SET account_id='10000000-0000-0000-0000-000000000003', currency='USD' WHERE id='60000000-0000-0000-0000-000000000001';
ROLLBACK;
\echo == S5b delete all parts together: EXPECT OK
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
DELETE FROM entry WHERE split_parent_id=:PARENT;
UPDATE entry SET amount=-1000 WHERE id=:PARENT;
COMMIT;
\echo == S3b split -600,-300: EXPECT ERROR at COMMIT
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,split_parent_id,category_id,created_by) VALUES
 (:ACC,'expense',-600,'CRC',now(),:PARENT,:CAT,:O),(:ACC,'expense',-300,'CRC',now(),:PARENT,:CAT,:O);
COMMIT;
\echo == S3c single part -1000: EXPECT ERROR at COMMIT
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,split_parent_id,category_id,created_by) VALUES (:ACC,'expense',-1000,'CRC',now(),:PARENT,:CAT,:O);
COMMIT;

\echo == S7 mapping as editor: EXPECT all t, tags={super}
BEGIN; SELECT set_config('app.user_id',:E,true) \g /dev/null
INSERT INTO category (id,owner_id,name,kind) VALUES ('21000000-0000-0000-0000-000000000001',:E,'food','expense'),('21000000-0000-0000-0000-000000000002',:E,'Gym','expense');
INSERT INTO tag (id,owner_id,name) VALUES ('31000000-0000-0000-0000-000000000001',:E,'SUPER'),('31000000-0000-0000-0000-000000000002',:E,'solo-mio');
SELECT pw_map_category(:ACC,'21000000-0000-0000-0000-000000000001') = :CAT AS maps_by_name,
       pw_map_tags(:ACC,ARRAY['31000000-0000-0000-0000-000000000001','31000000-0000-0000-0000-000000000002']::uuid[]) AS tags,
       pw_map_category(:ACC,:CAT) IS NULL AS owner_cat_passed_by_editor_null,
       pw_map_tags(:ACC,ARRAY[]::uuid[]) AS empty_tags;
SELECT pw_map_category(:ACC,'21000000-0000-0000-0000-000000000002') AS gym \gset
COMMIT;
RESET ROLE;
SELECT :'gym'::uuid = (SELECT id FROM category WHERE owner_id=:O AND is_system AND kind='expense') AS gym_maps_to_owner_shared;
SET ROLE coincraft_app;
\echo == S7b viewer mapping: EXPECT t
BEGIN; SELECT set_config('app.user_id',:V,true) \g /dev/null
SELECT pw_map_category(:ACC,(SELECT id FROM category WHERE owner_id=:V AND is_system AND kind='expense')) IS NULL AS viewer_null;
ROLLBACK;

\echo == S8 visibility: viewer sees Food not Secreta; stranger sees none
BEGIN; SELECT set_config('app.user_id',:V,true) \g /dev/null
SELECT 'viewer' who, name FROM category WHERE owner_id=:O ORDER BY name;
SELECT 'viewer' who, name FROM tag WHERE owner_id=:O;
ROLLBACK;
BEGIN; SELECT set_config('app.user_id',:X,true) \g /dev/null
SELECT 'stranger' who, count(*) FROM category WHERE owner_id=:O;
ROLLBACK;

\echo == S13 editor transfer shared -> own account: EXPECT OK
BEGIN; SELECT set_config('app.user_id',:E,true) \g /dev/null
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,created_by) VALUES ('50000000-0000-0000-0000-000000000021',:ACC,'transfer',-50,'CRC',now(),:E);
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,transfer_pair_id,created_by) VALUES ('50000000-0000-0000-0000-000000000022','10000000-0000-0000-0000-000000000002','transfer',50,'CRC',now(),'50000000-0000-0000-0000-000000000021',:E);
UPDATE entry SET transfer_pair_id='50000000-0000-0000-0000-000000000022' WHERE id='50000000-0000-0000-0000-000000000021';
COMMIT;

\echo == S14 setup two split parents: EXPECT OK
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,category_id,created_by) VALUES
 ('40000000-0000-0000-0000-000000000002',:ACC,'expense',-1000,'CRC',now(),:CAT,:O),
 ('40000000-0000-0000-0000-000000000003',:ACC,'expense',-1000,'CRC',now(),:CAT,:O);
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,split_parent_id,category_id,created_by) VALUES
 ('61000000-0000-0000-0000-000000000001',:ACC,'expense',-600,'CRC',now(),'40000000-0000-0000-0000-000000000002',:CAT,:O),
 ('61000000-0000-0000-0000-000000000002',:ACC,'expense',-400,'CRC',now(),'40000000-0000-0000-0000-000000000002',:CAT,:O),
 ('61000000-0000-0000-0000-000000000003',:ACC,'expense',-600,'CRC',now(),'40000000-0000-0000-0000-000000000003',:CAT,:O),
 ('61000000-0000-0000-0000-000000000004',:ACC,'expense',-400,'CRC',now(),'40000000-0000-0000-0000-000000000003',:CAT,:O);
COMMIT;
\echo == S15 swap parts between parents (sums still match): EXPECT ERROR
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
UPDATE entry SET split_parent_id='40000000-0000-0000-0000-000000000003' WHERE id='61000000-0000-0000-0000-000000000001';
UPDATE entry SET split_parent_id='40000000-0000-0000-0000-000000000002' WHERE id='61000000-0000-0000-0000-000000000003';
COMMIT;
\echo == S16 parent with parts changes account: EXPECT ERROR
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
UPDATE entry SET account_id='10000000-0000-0000-0000-000000000003', currency='USD' WHERE id='40000000-0000-0000-0000-000000000002';
ROLLBACK;
\echo == S17 parent with parts changes kind: EXPECT ERROR
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
UPDATE entry SET kind='income', amount=1000, category_id=NULL WHERE id='40000000-0000-0000-0000-000000000002';
ROLLBACK;
\echo == S18 parent becomes a part: EXPECT ERROR
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
UPDATE entry SET split_parent_id='40000000-0000-0000-0000-000000000003' WHERE id='40000000-0000-0000-0000-000000000002';
ROLLBACK;

\echo == S19 setup pair A<->B: EXPECT OK
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,created_by) VALUES ('70000000-0000-0000-0000-000000000001',:ACC,'transfer',-5,'CRC',now(),:O);
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,transfer_pair_id,created_by) VALUES ('70000000-0000-0000-0000-000000000002',:ACC,'transfer',5,'CRC',now(),'70000000-0000-0000-0000-000000000001',:O);
UPDATE entry SET transfer_pair_id='70000000-0000-0000-0000-000000000002' WHERE id='70000000-0000-0000-0000-000000000001';
COMMIT;
\echo == S20 re-point B->C with C->B while A->B: EXPECT ERROR at COMMIT
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (id,account_id,kind,amount,currency,occurred_at,transfer_pair_id,created_by) VALUES ('70000000-0000-0000-0000-000000000003',:ACC,'transfer',-5,'CRC',now(),'70000000-0000-0000-0000-000000000002',:O);
UPDATE entry SET transfer_pair_id='70000000-0000-0000-0000-000000000003' WHERE id='70000000-0000-0000-0000-000000000002';
COMMIT;
\echo == S21 pair of B set NULL while A->B: EXPECT ERROR at COMMIT
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
UPDATE entry SET transfer_pair_id=NULL WHERE id='70000000-0000-0000-0000-000000000002';
COMMIT;
\echo == S22 transfer without a pair (one-sided): EXPECT OK
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,created_by) VALUES (:ACC,'transfer',-7,'CRC',now(),:O);
COMMIT;

\set ATT '''80000000-0000-0000-0000-000000000001'''
\echo == S23 owner attaches a file row to their entry, another user as created_by: EXPECT OK, then ERROR
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO attachment (id,entry_id,created_by,mime,size,sha256) VALUES (:ATT,:PARENT,:O,'image/png',67,decode(repeat('ab',32),'hex'));
INSERT INTO attachment (entry_id,created_by,mime,size,sha256) VALUES (:PARENT,:E,'image/png',67,decode(repeat('ab',32),'hex'));
ROLLBACK;
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO attachment (id,entry_id,created_by,mime,size,sha256) VALUES (:ATT,:PARENT,:O,'image/png',67,decode(repeat('ab',32),'hex'));
COMMIT;
\echo == S24 viewer sees it but cannot attach; stranger sees nothing: EXPECT 1, ERROR, 0
BEGIN; SELECT set_config('app.user_id',:V,true) \g /dev/null
SELECT count(*) AS viewer_sees FROM attachment;
INSERT INTO attachment (entry_id,created_by,mime,size,sha256) VALUES (:PARENT,:V,'application/pdf',5,decode(repeat('ab',32),'hex'));
ROLLBACK;
BEGIN; SELECT set_config('app.user_id',:X,true) \g /dev/null
SELECT count(*) AS stranger_sees FROM attachment;
ROLLBACK;
\echo == S25 viewer delete is a no-op, nobody updates, a bad mime is refused: EXPECT DELETE 0, ERROR, ERROR
BEGIN; SELECT set_config('app.user_id',:V,true) \g /dev/null
DELETE FROM attachment WHERE id=:ATT;
COMMIT;
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
UPDATE attachment SET size=1 WHERE id=:ATT;
ROLLBACK;
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO attachment (entry_id,created_by,mime,size,sha256) VALUES (:PARENT,:O,'image/svg+xml',5,decode(repeat('ab',32),'hex'));
ROLLBACK;
\echo == S26 pw_convert: higher number per direction, override wins, latest earlier day, else NULL: EXPECT -5120.0000 19.7628 5000.0000 20.0000 t t
INSERT INTO fx_rate (day,base,quote,buy,sell,source) VALUES ('2026-10-15','USD','CRC',505.10,512.00,'bccr'),('2026-10-17','USD','CRC',506.00,513.50,'manual');
SELECT pw_convert(-10,'USD','CRC','2026-10-16T12:00Z',NULL) AS usd_crc,
       pw_convert(10000,'CRC','USD','2026-10-18T05:30Z',NULL) AS crc_usd,
       pw_convert(10,'USD','CRC','2026-10-16T12:00Z',500) AS ovr_usd_crc,
       pw_convert(10000,'CRC','USD','2026-10-18T05:30Z',500) AS ovr_crc_usd,
       pw_convert(10,'USD','CRC','2026-10-14T12:00Z',NULL) IS NULL AS before_rows,
       pw_convert(10,'EUR','CRC','2026-10-16T12:00Z',NULL) IS NULL AS eur;
\echo == S27 override as the first pw_convert call of a fresh session (0011): EXPECT 5000.0000, then 20.0000
\set QUIET on
\c
SET ROLE coincraft_app;
\set QUIET off
SELECT pw_convert(10,'USD','CRC','2026-10-16T12:00Z',500) AS ovr_usd_crc;
\set QUIET on
\c
SET ROLE coincraft_app;
\set QUIET off
SELECT pw_convert(10000,'CRC','USD','2026-10-18T05:30Z',500) AS ovr_crc_usd;

\echo == S11 idempotency dup: EXPECT ERROR 23505
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,created_by,idempotency_key) VALUES (:ACC,'expense',-1,'CRC',now(),:O,'k1'),(:ACC,'expense',-1,'CRC',now(),:O,'k1');
ROLLBACK;

\echo == S9 setup split again, then delete editor and owner users: EXPECT OK
BEGIN; SELECT set_config('app.user_id',:O,true) \g /dev/null
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,split_parent_id,category_id,created_by) VALUES
 (:ACC,'expense',-500,'CRC',now(),:PARENT,:CAT,:O);
SELECT set_config('app.user_id',:E,true) \g /dev/null
INSERT INTO entry (account_id,kind,amount,currency,occurred_at,split_parent_id,category_id,created_by) VALUES
 (:ACC,'expense',-500,'CRC',now(),:PARENT,:CAT,:E);
COMMIT;
RESET ROLE;
DELETE FROM app_user WHERE id=:E;
DELETE FROM app_user WHERE id=:O;
SELECT count(*) AS entries_left FROM entry;
