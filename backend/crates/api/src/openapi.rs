//! The OpenAPI spec, collected from the router itself (utoipa-axum): the committed
//! `frontend/src/lib/api/openapi.json` is generated from it, and the TS client from that.
use crate::{AppState, error, files, oauth, oidc, routes, secrets, tokens};
use axum::extract::DefaultBodyLimit;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;

/// Every API route, each with its OpenAPI operation: `routes!` only takes `#[utoipa::path]`
/// handlers, so the router is the spec.
pub(crate) fn api_routes() -> OpenApiRouter<AppState> {
    use routes::{
        about, accounts, admin, admin_users, attachments, audit, auth, bank_import, bank_pattern,
        budgets, categories, channels, entries, exports, graphs, import, installments, instance,
        llm, locations, notifications, planning, purge, rules, summary, totp, transfers,
    };
    use utoipa_axum::routes as r;
    let upload = OpenApiRouter::new()
        .routes(r!(attachments::list, attachments::upload))
        .layer(DefaultBodyLimit::max(files::MAX_BYTES + 64 * 1024));
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(r!(crate::health))
        .routes(r!(about::about))
        .routes(r!(auth::login))
        .routes(r!(oidc::status))
        .routes(r!(oidc::start))
        .routes(r!(oidc::callback))
        .routes(r!(oidc::finish))
        .routes(r!(oidc::cancel))
        .routes(r!(oidc::reauth))
        .routes(r!(oidc::link, oidc::unlink))
        .routes(r!(auth::logout))
        .routes(r!(auth::me, auth::update_me))
        .routes(r!(auth::sessions))
        .routes(r!(auth::revoke_session))
        .routes(r!(auth::trusted_devices))
        .routes(r!(auth::revoke_trusted_device))
        .routes(r!(auth::change_password))
        .routes(r!(auth::change_email))
        .routes(r!(totp::setup))
        .routes(r!(totp::enable))
        .routes(r!(totp::disable))
        .routes(r!(totp::regenerate_recovery))
        .routes(r!(secrets::list))
        .routes(r!(secrets::put_one, secrets::delete_one))
        .routes(r!(channels::get_one, channels::put_one))
        .routes(r!(channels::test))
        .routes(r!(channels::reactivate))
        .routes(r!(channels::detect))
        .routes(r!(channels::push_key))
        .routes(r!(channels::subscribe))
        .routes(r!(channels::unsubscribe))
        .routes(r!(tokens::list, tokens::create))
        .routes(r!(tokens::revoke))
        .routes(r!(oauth::authorize_info, oauth::authorize))
        .routes(r!(oauth::grants))
        .routes(r!(oauth::revoke_grant))
        .routes(r!(accounts::list, accounts::create))
        .routes(r!(accounts::update, accounts::delete))
        .routes(r!(accounts::adjust))
        .routes(r!(accounts::put_order))
        .routes(r!(purge::counts))
        .routes(r!(purge::all_movements))
        .routes(r!(purge::user))
        .routes(r!(purge::account_movements))
        .routes(r!(accounts::shares, accounts::put_share))
        .routes(r!(accounts::delete_share))
        .routes(r!(categories::list_categories, categories::create_category))
        .routes(r!(categories::update_category, categories::delete_category))
        .routes(r!(categories::list_tags, categories::create_tag))
        .routes(r!(categories::update_tag, categories::delete_tag))
        .routes(r!(summary::summary))
        .routes(r!(graphs::graphs))
        .routes(r!(graphs::graph_entries))
        .routes(r!(planning::planning))
        .routes(r!(locations::locations))
        .routes(r!(entries::list, entries::create))
        .routes(r!(entries::projected))
        .routes(r!(entries::get_one, entries::update, entries::delete))
        .routes(r!(entries::put_split, entries::delete_split))
        .routes(r!(entries::unlink_rule))
        .routes(r!(installments::convert))
        .routes(r!(installments::payoff, installments::undo_payoff))
        .routes(r!(
            installments::get_plan,
            installments::update_plan,
            installments::delete_plan
        ))
        .routes(r!(exports::list, exports::create))
        .routes(r!(exports::file))
        .routes(r!(exports::delete))
        .routes(r!(budgets::list, budgets::create))
        .routes(r!(budgets::hint))
        .routes(r!(budgets::total))
        .routes(r!(budgets::expenses))
        .routes(r!(budgets::get_one, budgets::update, budgets::delete))
        .routes(r!(budgets::shares, budgets::put_share))
        .routes(r!(budgets::delete_share))
        .routes(r!(budgets::put_carry))
        .routes(r!(
            bank_import::get_source,
            bank_import::put_source,
            bank_import::disconnect
        ))
        .routes(r!(bank_import::test))
        .routes(r!(bank_import::banks))
        .routes(r!(bank_import::hints))
        .routes(r!(bank_import::put_map))
        .routes(r!(bank_import::dry_run))
        .routes(r!(bank_import::run_now))
        .routes(r!(bank_import::activate))
        .routes(r!(bank_import::pause))
        .routes(r!(bank_import::resume))
        .routes(r!(bank_import::list_rules, bank_import::put_rule))
        .routes(r!(bank_import::preview_rule))
        .routes(r!(bank_import::delete_rule))
        .routes(r!(bank_import::list_template_rules))
        .routes(r!(
            bank_import::put_template_rule,
            bank_import::delete_template_rule
        ))
        .routes(r!(bank_pattern::sender_mails))
        .routes(r!(bank_pattern::anonymize))
        .routes(r!(bank_pattern::generate))
        .routes(r!(bank_pattern::validate))
        .routes(r!(bank_pattern::list, bank_pattern::save))
        .routes(r!(bank_pattern::patch, bank_pattern::delete))
        .routes(r!(bank_pattern::mute))
        .routes(r!(llm::get_llm, llm::put_llm, llm::delete_llm))
        .routes(r!(llm::test_llm))
        .routes(r!(llm::put_names))
        .routes(r!(
            llm::get_endpoint,
            llm::put_endpoint,
            llm::delete_endpoint
        ))
        .routes(r!(llm::test_endpoint))
        .routes(r!(bank_import::review))
        .routes(r!(bank_import::assign_account))
        .routes(r!(bank_import::create_entry))
        .routes(r!(bank_import::dismiss))
        .routes(r!(bank_import::link_candidates))
        .routes(r!(bank_import::link_occurrence))
        .routes(r!(bank_import::unlink_occurrence))
        .routes(r!(bank_import::dismiss_ignored))
        .routes(r!(bank_import::full_text))
        .routes(r!(
            bank_pattern::review_ignore::preview,
            bank_pattern::review_ignore::save
        ))
        .routes(r!(rules::list, rules::create))
        .routes(r!(rules::update, rules::delete))
        .merge(upload)
        .routes(r!(attachments::download, attachments::delete))
        .routes(r!(import::providers))
        .routes(r!(import::preview))
        .routes(r!(import::start))
        .routes(r!(import::latest))
        .routes(r!(notifications::list))
        .routes(r!(notifications::read))
        .routes(r!(notifications::dismiss))
        .routes(r!(transfers::create))
        .routes(r!(transfers::update))
        .routes(r!(transfers::convert))
        .routes(r!(transfers::suggest))
        .routes(r!(secrets::settings))
        .routes(r!(secrets::put_fx, secrets::delete_fx))
        .routes(r!(admin::fx_status))
        .routes(r!(admin::fx_put_source))
        .routes(r!(admin::fx_put_rate))
        .routes(r!(admin::fx_fetch))
        .routes(r!(admin::accept_invite))
        .routes(r!(admin::list_invites, admin::create_invite))
        .routes(r!(admin::delete_invite))
        .routes(r!(admin::renew_invite))
        .routes(r!(admin::list_users))
        .routes(r!(audit::list))
        .routes(r!(admin_users::preview))
        .routes(r!(admin_users::transfer))
        .routes(r!(admin_users::delete_user))
        .routes(r!(admin_users::policy, admin_users::set_policy))
        .routes(r!(admin::disable_user))
        .routes(r!(admin::enable_user))
        .routes(r!(admin::create_reset_link))
        .routes(r!(admin::reset_password))
        .routes(r!(instance::diagnostics))
        .routes(r!(instance::get_mcp, instance::put_mcp))
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "CoinCraft",
        description = "CoinCraft HTTP API, served under /api."
    ),
    components(schemas(error::ErrorBody, routes::bank_import::Tab))
)]
struct ApiDoc;

/// The API spec (`coincraft-cli openapi`; committed as `frontend/src/lib/api/openapi.json`). Never
/// served by the app. Every operation also answers errors as `ErrorBody`, and gets a stable
/// `operationId` from its method and path (handler names repeat across modules).
pub fn openapi() -> utoipa::openapi::OpenApi {
    use utoipa::openapi::{RefOr, ResponseBuilder, content::ContentBuilder};
    let mut doc = api_routes().into_openapi();
    let error = ResponseBuilder::new()
        .description("Error: `code` is stable, `message` is English text")
        .content(
            "application/json",
            ContentBuilder::new()
                .schema(Some(utoipa::openapi::Ref::from_schema_name("ErrorBody")))
                .build(),
        )
        .build();
    for (path, item) in doc.paths.paths.iter_mut() {
        let ops = [
            ("get", &mut item.get),
            ("put", &mut item.put),
            ("post", &mut item.post),
            ("delete", &mut item.delete),
            ("patch", &mut item.patch),
        ];
        for (method, op) in ops {
            let Some(op) = op else { continue };
            let id: String = format!("{method}{path}")
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            op.operation_id = Some(id.replace("__", "_").trim_end_matches('_').to_string());
            op.responses
                .responses
                .insert("default".into(), RefOr::T(error.clone()));
        }
    }
    doc
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::BTreeSet;

    const SPEC_FILE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../frontend/src/lib/api/openapi.json"
    );

    fn spec() -> Value {
        serde_json::to_value(openapi()).unwrap()
    }

    #[test]
    fn spec_covers_every_route() {
        let want: BTreeSet<(&str, &str)> = [
            ("get", "/health"),
            ("get", "/about"),
            ("post", "/auth/login"),
            ("get", "/auth/oidc"),
            ("post", "/auth/oidc/start"),
            ("get", "/auth/oidc/callback"),
            ("post", "/auth/oidc/finish"),
            ("post", "/auth/oidc/cancel"),
            ("post", "/auth/oidc/reauth"),
            ("post", "/me/oidc"),
            ("delete", "/me/oidc"),
            ("post", "/auth/logout"),
            ("post", "/auth/accept-invite"),
            ("post", "/auth/reset-password"),
            ("get", "/me"),
            ("patch", "/me"),
            ("get", "/me/sessions"),
            ("delete", "/me/sessions/{id}"),
            ("get", "/me/trusted-devices"),
            ("delete", "/me/trusted-devices/{id}"),
            ("put", "/me/password"),
            ("put", "/me/email"),
            ("post", "/me/totp/setup"),
            ("post", "/me/totp/enable"),
            ("post", "/me/totp/disable"),
            ("post", "/me/totp/recovery"),
            ("get", "/me/secrets"),
            ("put", "/me/secrets/{kind}"),
            ("delete", "/me/secrets/{kind}"),
            ("get", "/me/channels/{kind}"),
            ("put", "/me/channels/{kind}"),
            ("post", "/me/channels/{kind}/test"),
            ("post", "/me/channels/{kind}/reactivate"),
            ("post", "/me/channels/telegram/detect"),
            ("get", "/me/tokens"),
            ("post", "/me/tokens"),
            ("delete", "/me/tokens/{id}"),
            ("get", "/accounts"),
            ("post", "/accounts"),
            ("patch", "/accounts/{id}"),
            ("delete", "/accounts/{id}"),
            ("post", "/accounts/{id}/adjust"),
            ("put", "/accounts/order"),
            ("get", "/accounts/{id}/shares"),
            ("put", "/accounts/{id}/shares"),
            ("delete", "/accounts/{id}/shares/{user_id}"),
            ("get", "/budgets/{id}/shares"),
            ("put", "/budgets/{id}/shares"),
            ("delete", "/budgets/{id}/shares/{user_id}"),
            ("get", "/categories"),
            ("post", "/categories"),
            ("patch", "/categories/{id}"),
            ("delete", "/categories/{id}"),
            ("get", "/tags"),
            ("post", "/tags"),
            ("patch", "/tags/{id}"),
            ("delete", "/tags/{id}"),
            ("get", "/summary"),
            ("get", "/graphs"),
            ("get", "/graphs/entries"),
            ("get", "/planning"),
            ("get", "/locations"),
            ("get", "/entries"),
            ("get", "/entries/projected"),
            ("post", "/entries"),
            ("get", "/entries/{id}"),
            ("patch", "/entries/{id}"),
            ("delete", "/entries/{id}"),
            ("put", "/entries/{id}/split"),
            ("delete", "/entries/{id}/split"),
            ("post", "/entries/{id}/unlink-rule"),
            ("post", "/entries/{id}/installments"),
            ("post", "/installment-plans/{id}/payoff"),
            ("delete", "/installment-plans/{id}/payoff"),
            ("get", "/installment-plans/{id}"),
            ("patch", "/installment-plans/{id}"),
            ("delete", "/installment-plans/{id}"),
            ("get", "/exports"),
            ("post", "/exports"),
            ("get", "/exports/{id}/file"),
            ("delete", "/exports/{id}"),
            ("get", "/budgets"),
            ("post", "/budgets"),
            ("get", "/budgets/hint"),
            ("get", "/budgets/{id}"),
            ("patch", "/budgets/{id}"),
            ("delete", "/budgets/{id}"),
            ("put", "/budgets/{id}/carry"),
            ("get", "/budgets/total"),
            ("get", "/budgets/{id}/expenses"),
            ("get", "/rules"),
            ("post", "/rules"),
            ("patch", "/rules/{id}"),
            ("delete", "/rules/{id}"),
            ("get", "/entries/{id}/attachments"),
            ("post", "/entries/{id}/attachments"),
            ("get", "/attachments/{id}"),
            ("delete", "/attachments/{id}"),
            ("get", "/import/providers"),
            ("get", "/import/preview"),
            ("post", "/import/runs"),
            ("get", "/import/runs/latest"),
            ("get", "/notifications"),
            ("post", "/notifications/{id}/read"),
            ("post", "/notifications/{id}/dismiss"),
            ("post", "/transfers"),
            ("patch", "/transfers/{id}"),
            ("post", "/entries/{id}/convert-to-transfer"),
            ("get", "/transfers/suggest"),
            ("get", "/push/key"),
            ("post", "/me/push-subscriptions"),
            ("delete", "/me/push-subscriptions/{id}"),
            ("get", "/admin/settings"),
            ("put", "/admin/settings/fx_token"),
            ("delete", "/admin/settings/fx_token"),
            ("get", "/admin/fx"),
            ("put", "/admin/fx/source"),
            ("put", "/admin/fx/rates/{day}"),
            ("post", "/admin/fx/fetch"),
            ("get", "/admin/invites"),
            ("post", "/admin/invites"),
            ("delete", "/admin/invites/{id}"),
            ("post", "/admin/invites/{id}/renew"),
            ("get", "/admin/diagnostics"),
            ("get", "/admin/mcp"),
            ("put", "/admin/mcp"),
            ("get", "/admin/users"),
            ("get", "/admin/audit"),
            ("get", "/admin/users/{id}/purge-preview"),
            ("post", "/admin/users/{id}/transfer"),
            ("post", "/admin/users/{id}/delete"),
            ("get", "/admin/policy"),
            ("put", "/admin/policy"),
            ("post", "/admin/users/{id}/disable"),
            ("post", "/admin/users/{id}/enable"),
            ("post", "/admin/users/{id}/reset-link"),
            ("get", "/bank-import/source"),
            ("put", "/bank-import/source"),
            ("delete", "/bank-import/source"),
            ("post", "/bank-import/source/test"),
            ("get", "/bank-import/banks"),
            ("get", "/bank-import/hints"),
            ("put", "/bank-import/account-map"),
            ("post", "/bank-import/dry-run"),
            ("post", "/bank-import/run"),
            ("post", "/bank-import/activate"),
            ("post", "/bank-import/pause"),
            ("post", "/bank-import/resume"),
            ("get", "/bank-import/rules"),
            ("put", "/bank-import/rules"),
            ("get", "/bank-import/rules/preview"),
            ("delete", "/bank-import/rules/{id}"),
            ("get", "/bank-import/template-rules"),
            ("put", "/bank-import/template-rules/{id}"),
            ("delete", "/bank-import/template-rules/{id}"),
            ("put", "/bank-import/patterns/{id}/mute"),
            ("get", "/bank-import/senders/{domain}/mails"),
            ("post", "/bank-import/patterns/anonymize"),
            ("post", "/bank-import/patterns/generate"),
            ("post", "/bank-import/patterns/validate"),
            ("get", "/bank-import/patterns"),
            ("post", "/bank-import/patterns"),
            ("patch", "/bank-import/patterns/{id}"),
            ("delete", "/bank-import/patterns/{id}"),
            ("get", "/me/llm"),
            ("put", "/me/llm"),
            ("delete", "/me/llm"),
            ("post", "/me/llm/test"),
            ("put", "/me/llm/names"),
            ("get", "/admin/llm-endpoint"),
            ("put", "/admin/llm-endpoint"),
            ("delete", "/admin/llm-endpoint"),
            ("post", "/admin/llm-endpoint/test"),
            ("get", "/review/bank"),
            ("post", "/review/bank/{id}/assign-account"),
            ("post", "/review/bank/{id}/create-entry"),
            ("post", "/review/bank/{id}/dismiss"),
            ("get", "/review/bank/{id}/link-candidates"),
            ("post", "/review/bank/{id}/link"),
            ("post", "/review/bank/{id}/unlink"),
            ("post", "/review/bank/dismiss-ignored"),
            ("get", "/review/bank/{id}/full-text"),
            ("get", "/review/bank/{id}/ignore-rule"),
            ("post", "/review/bank/{id}/ignore-rule"),
            ("get", "/me/purge"),
            ("post", "/me/purge/movements"),
            ("post", "/me/purge/user"),
            ("post", "/accounts/{id}/purge"),
            ("get", "/oauth/authorize"),
            ("post", "/oauth/authorize"),
            ("get", "/me/oauth-grants"),
            ("delete", "/me/oauth-grants/{id}"),
        ]
        .into();
        let spec = spec();
        let got: BTreeSet<(&str, &str)> = spec["paths"]
            .as_object()
            .unwrap()
            .iter()
            .flat_map(|(p, item)| {
                item.as_object()
                    .unwrap()
                    .keys()
                    .map(move |m| (m.as_str(), p.as_str()))
            })
            .collect();
        assert_eq!(got, want);
        // Each operation documents its errors and has a unique id.
        let ops: Vec<&Value> = spec["paths"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|i| i.as_object().unwrap().values())
            .collect();
        let ids: BTreeSet<&str> = ops
            .iter()
            .map(|o| o["operationId"].as_str().unwrap())
            .collect();
        assert_eq!(ids.len(), ops.len());
        assert!(ops.iter().all(|o| o["responses"]["default"].is_object()));
    }

    /// `UPDATE_OPENAPI=1 cargo test openapi` rewrites the committed file.
    #[test]
    fn file_is_current() {
        let now = openapi().to_pretty_json().unwrap() + "\n";
        if std::env::var_os("UPDATE_OPENAPI").is_some() {
            std::fs::write(SPEC_FILE, &now).unwrap();
        }
        let committed = std::fs::read_to_string(SPEC_FILE).unwrap_or_default();
        assert!(
            committed == now,
            "{SPEC_FILE} is stale: run `UPDATE_OPENAPI=1 cargo test openapi`, then `pnpm gen:api`"
        );
    }

    /// Collects every `$ref`'d schema name under `v`.
    fn refs(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::Object(m) => {
                if let Some(Value::String(r)) = m.get("$ref") {
                    out.insert(r.trim_start_matches("#/components/schemas/").into());
                }
                m.values().for_each(|x| refs(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| refs(x, out)),
            _ => {}
        }
    }

    /// Property names anywhere in a schema (nested objects, allOf/oneOf, items).
    fn props(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::Object(m) => {
                if let Some(Value::Object(p)) = m.get("properties") {
                    out.extend(p.keys().cloned());
                }
                m.values().for_each(|x| props(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| props(x, out)),
            _ => {}
        }
    }

    #[test]
    fn no_secret_fields() {
        let spec = spec();
        let schemas = &spec["components"]["schemas"];
        // Response schemas, followed through their references.
        let mut todo = BTreeSet::new();
        for item in spec["paths"].as_object().unwrap().values() {
            for op in item.as_object().unwrap().values() {
                refs(&op["responses"], &mut todo);
            }
        }
        let mut seen = BTreeSet::new();
        while let Some(name) = todo.pop_first() {
            if seen.insert(name.clone()) {
                refs(&schemas[&name], &mut todo);
            }
        }
        assert!(seen.contains("EntryOut") && seen.contains("FxStatus"));
        // Shown once, by design.
        let allowed = [
            ("CreatedToken", "token"),
            ("InviteOut", "token"),
            ("ResetLinkOut", "token"),
            ("TotpSetup", "secret"),
            ("TotpSetup", "otpauth_url"),
        ];
        for name in &seen {
            let mut names = BTreeSet::new();
            props(&schemas[name], &mut names);
            for p in names {
                let secretish = ["password", "token", "secret", "value"].contains(&p.as_str());
                assert!(
                    !secretish || allowed.contains(&(name.as_str(), p.as_str())),
                    "response schema {name} has a field `{p}`"
                );
            }
        }
        // Requests may carry them (sanity check that the walk is not vacuous).
        assert!(!seen.contains("LoginReq") && !seen.contains("ValueReq"));
    }

    #[test]
    fn money_is_string_in_the_spec() {
        let spec = spec();
        let s = &spec["components"]["schemas"];
        for (schema, field) in [
            ("EntryOut", "amount"),
            ("EntryOut", "amount_main"),
            ("AccountOut", "balance"),
            ("FxRateOut", "buy"),
            ("LocationIn", "latitude"),
        ] {
            let t = &s[schema]["properties"][field]["type"];
            assert!(
                t == "string" || t == &serde_json::json!(["string", "null"]),
                "{schema}.{field}: {t}"
            );
        }
    }
}
