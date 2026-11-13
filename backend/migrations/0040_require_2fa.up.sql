-- When on, a user without two-factor can only set it up (and sign out): see session.rs.
ALTER TABLE instance_setting ADD COLUMN require_2fa BOOLEAN NOT NULL DEFAULT false;
