DROP TABLE llm_endpoint;
DROP TABLE llm_user;
DROP TABLE bank_pattern;
DROP FUNCTION pw_is_admin();
DELETE FROM secret WHERE kind = 'llm_api_key';
