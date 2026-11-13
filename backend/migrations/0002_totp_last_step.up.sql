-- Last accepted TOTP time step (unix/30); a code at or before it is a replay.
ALTER TABLE app_user ADD COLUMN totp_last_step BIGINT;
