-- Side of the screen the + button sits on below the lg breakpoint; from lg up it is always right.
ALTER TABLE app_user
    ADD COLUMN fab_side text NOT NULL DEFAULT 'right' CHECK (fab_side IN ('left', 'right'));
