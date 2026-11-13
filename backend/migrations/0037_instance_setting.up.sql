-- Instance-wide switches (admin only, checked in the handler). One row; MCP stays on for
-- existing instances and new installs.
CREATE TABLE instance_setting (
    id          BOOLEAN PRIMARY KEY DEFAULT true CHECK (id),
    mcp_enabled BOOLEAN NOT NULL DEFAULT true
);
INSERT INTO instance_setting DEFAULT VALUES;
REVOKE ALL ON instance_setting FROM coincraft_app;
GRANT SELECT, UPDATE ON instance_setting TO coincraft_app;
