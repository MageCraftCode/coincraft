CREATE OR REPLACE FUNCTION pw_account_balance(acc uuid) RETURNS numeric
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public, pg_temp AS $$
    SELECT a.initial_balance + COALESCE((SELECT sum(e.amount) FROM entry e
                                         WHERE e.account_id = a.id
                                           AND NOT EXISTS (SELECT 1 FROM entry c WHERE c.split_parent_id = e.id)), 0)
    FROM account a WHERE a.id = acc AND pw_account_access(acc) IS NOT NULL
$$;
DROP TABLE budget_carry_override;
DROP TABLE budget_limit;
DROP TABLE budget;
DROP FUNCTION pw_budget_check();
ALTER TABLE entry DROP CONSTRAINT entry_occurrence, DROP CONSTRAINT entry_rule_fk,
    DROP COLUMN rule_id, DROP COLUMN occurrence_date;
DROP TABLE recurrence_rule;
DROP FUNCTION pw_rule_check();
