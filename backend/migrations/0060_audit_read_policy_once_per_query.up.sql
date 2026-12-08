-- audit_event_read called pw_is_admin() once per row (a count over 146,000 rows took ~1.1 s). Wrapped in a
-- sub-select it is an InitPlan, evaluated once per query. Same access: only an enabled admin reads.
ALTER POLICY audit_event_read ON audit_event USING ((SELECT pw_is_admin()));
