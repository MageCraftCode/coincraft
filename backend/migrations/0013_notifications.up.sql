-- M6b notifications: in-app inbox, per-user channel settings, web-push subscriptions and the
-- delivery queue. All owner-only; `test` notices are never stored.
CREATE TABLE notification (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id   uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    kind       text NOT NULL CHECK (kind IN ('reminder','account_below_limit','job_paused','report_ready','fx_failing')),
    name       text NOT NULL DEFAULT '' CHECK (length(name) <= 200),
    ref_kind   text CHECK (ref_kind IN ('entry','account','job','report')),
    ref_id     uuid,
    dedup_key  text NOT NULL CHECK (length(dedup_key) BETWEEN 1 AND 200),
    created_at timestamptz NOT NULL DEFAULT now(),
    read_at    timestamptz,
    dismissed_at timestamptz,
    UNIQUE (owner_id, dedup_key)
);
CREATE INDEX notification_open ON notification (owner_id, created_at DESC) WHERE dismissed_at IS NULL;

CREATE TABLE notification_channel (
    owner_id        uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    kind            text NOT NULL CHECK (kind IN ('push','email','telegram')),
    enabled         boolean NOT NULL DEFAULT true,
    config          jsonb NOT NULL DEFAULT '{}',
    status          text NOT NULL DEFAULT 'unset' CHECK (status IN ('ok','failing','unset')),
    last_error_code text CHECK (last_error_code ~ '^[a-z_]{1,40}$'),
    last_delivery_at timestamptz,
    updated_at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (owner_id, kind)
);

CREATE TABLE push_subscription (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id   uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    endpoint   text NOT NULL UNIQUE CHECK (length(endpoint) <= 1000),
    p256dh     text NOT NULL,
    auth       text NOT NULL,
    label      text NOT NULL CHECK (length(label) BETWEEN 1 AND 100),
    created_at timestamptz NOT NULL DEFAULT now(),
    last_delivery_at timestamptz
);

-- owner_id is denormalised from the notification so the policy is a plain owner match.
CREATE TABLE delivery (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id        uuid NOT NULL REFERENCES app_user ON DELETE CASCADE,
    notification_id uuid NOT NULL REFERENCES notification ON DELETE CASCADE,
    channel         text NOT NULL CHECK (channel IN ('push','email','telegram')),
    attempts        int NOT NULL DEFAULT 0,
    next_at         timestamptz NOT NULL DEFAULT now(),
    state           text NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','sent','failed')),
    last_error_code text CHECK (last_error_code ~ '^[a-z_]{1,40}$'),
    UNIQUE (notification_id, channel)
);
CREATE INDEX delivery_due ON delivery (owner_id, next_at) WHERE state = 'pending';

ALTER TABLE entry
    ADD COLUMN remind_at timestamptz,
    ADD COLUMN reminded_at timestamptz;
CREATE INDEX entry_remind_due ON entry (remind_at) WHERE reminded_at IS NULL AND remind_at IS NOT NULL;
ALTER TABLE app_user ADD COLUMN monthly_report boolean NOT NULL DEFAULT false;
ALTER TABLE account
    ADD COLUMN limit_below boolean NOT NULL DEFAULT false,
    ADD COLUMN limit_epoch int NOT NULL DEFAULT 0;

ALTER TABLE notification ENABLE ROW LEVEL SECURITY;
ALTER TABLE notification FORCE ROW LEVEL SECURITY;
CREATE POLICY notification_owner ON notification FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());
ALTER TABLE notification_channel ENABLE ROW LEVEL SECURITY;
ALTER TABLE notification_channel FORCE ROW LEVEL SECURITY;
CREATE POLICY notification_channel_owner ON notification_channel FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());
ALTER TABLE push_subscription ENABLE ROW LEVEL SECURITY;
ALTER TABLE push_subscription FORCE ROW LEVEL SECURITY;
CREATE POLICY push_subscription_owner ON push_subscription FOR ALL
    USING (owner_id = pw_uid()) WITH CHECK (owner_id = pw_uid());
ALTER TABLE delivery ENABLE ROW LEVEL SECURITY;
ALTER TABLE delivery FORCE ROW LEVEL SECURITY;
CREATE POLICY delivery_owner ON delivery FOR ALL
    USING (owner_id = pw_uid())
    WITH CHECK (owner_id = pw_uid() AND EXISTS (
        SELECT 1 FROM notification n WHERE n.id = notification_id AND n.owner_id = pw_uid()));

REVOKE ALL ON notification, notification_channel, push_subscription, delivery FROM pwallet_app;
GRANT SELECT, INSERT, UPDATE ON notification TO pwallet_app;
GRANT SELECT, INSERT, UPDATE, DELETE ON notification_channel, push_subscription, delivery TO pwallet_app;
