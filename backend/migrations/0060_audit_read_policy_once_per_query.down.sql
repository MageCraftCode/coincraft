ALTER POLICY audit_event_read ON audit_event USING (pw_is_admin());
