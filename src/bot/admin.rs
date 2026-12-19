use crate::bot::handlers::{format_int, send_html_reply};
use crate::bot::AppState;
use crate::format::{escape_html, escape_html_attr};
use std::sync::Arc;
use teloxide::payloads::EditMessageTextSetters;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, MessageId, ParseMode};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Sends a startup notification DM with the Admin Toolbox keyboard to every configured admin ID.
pub async fn notify_admins_online(bot: &Bot, state: &Arc<AppState>) {
    if state.config.admin_user_ids.is_empty() {
        return;
    }

    let body = build_online_message(state).await;
    let kb = admin_panel_keyboard();

    for &admin_id in &state.config.admin_user_ids {
        match send_html_reply(bot, ChatId(admin_id), None, &body, Some(kb.clone())).await {
            Ok(()) => {
                tracing::info!(admin_id, "Sent startup online notification to admin");
            }
            Err(err) => {
                tracing::warn!(
                    admin_id,
                    error = %err,
                    "Failed to send startup notification to admin (make sure the admin has started a DM with the bot)"
                );
            }
        }
    }
}

/// Sends a graceful shutdown notification DM to every configured admin ID (bounded by a 5s timeout
/// so Podman/systemd stops complete well before SIGKILL).
pub async fn notify_admins_offline(bot: &Bot, state: &Arc<AppState>, reason: &str) {
    if state.config.admin_user_ids.is_empty() {
        return;
    }

    let body = build_offline_message(state, reason).await;
    let send_all = async {
        for &admin_id in &state.config.admin_user_ids {
            match send_html_reply(bot, ChatId(admin_id), None, &body, None).await {
                Ok(()) => {
                    tracing::info!(admin_id, reason, "Sent shutdown offline notification to admin");
                }
                Err(err) => {
                    tracing::warn!(
                        admin_id,
                        error = %err,
                        "Failed to send shutdown notification to admin"
                    );
                }
            }
        }
    };

    if tokio::time::timeout(std::time::Duration::from_secs(5), send_all)
        .await
        .is_err()
    {
        tracing::warn!("Timed out waiting to deliver admin offline notification(s)");
    }
}

pub async fn handle_admin_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    args: &str,
) -> ResponseResult<()> {
    let user_id = msg.from.as_ref().map(|u| u.id.0 as i64).unwrap_or(0);
    if !state.config.is_admin(user_id) {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "⛔ <b>Admin only.</b> Configure <code>ADMIN_USER_ID</code> in the server environment to enable the Admin Toolbox.",
            None,
        )
        .await?;
        return Ok(());
    }

    let mut parts = args.trim().splitn(2, char::is_whitespace);
    let sub = parts.next().unwrap_or("").to_lowercase();
    let rest = parts.next().unwrap_or("").trim();

    match sub.as_str() {
        "" | "status" | "stats" | "menu" | "panel" => {
            let html = build_admin_panel_html(state).await;
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &html,
                Some(admin_panel_keyboard()),
            )
            .await?;
        }
        "users" => {
            let html = build_admin_users_html(state).await;
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &html,
                Some(admin_back_keyboard()),
            )
            .await?;
        }
        "chats" | "groups" => {
            let html = build_admin_chats_html(state).await;
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &html,
                Some(admin_back_keyboard()),
            )
            .await?;
        }
        "errors" | "logs" => {
            let html = build_admin_errors_html(state).await;
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &html,
                Some(admin_errors_keyboard()),
            )
            .await?;
        }
        "clearerrors" => {
            let n = state.db.clear_error_logs().await.unwrap_or(0);
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &format!("🧹 Cleared <b>{n}</b> error log entry(s)."),
                None,
            )
            .await?;
        }
        "prune" => {
            match state
                .db
                .prune_expired_messages(state.config.buffer_max_age_hours)
                .await
            {
                Ok(n) => {
                    send_html_reply(
                        bot,
                        msg.chat.id,
                        Some(msg.id),
                        &format!("🧹 Pruned <b>{n}</b> expired buffered message(s)."),
                        None,
                    )
                    .await?;
                }
                Err(err) => {
                    tracing::error!(error = %err, "Admin prune failed");
                    send_html_reply(bot, msg.chat.id, Some(msg.id), "❌ Prune failed.", None)
                        .await?;
                }
            }
        }
        "wipe" => {
            let Ok(target_chat_id) = rest.parse::<i64>() else {
                send_html_reply(
                    bot,
                    msg.chat.id,
                    Some(msg.id),
                    "Usage: <code>/admin wipe &lt;chat_id&gt;</code>",
                    None,
                )
                .await?;
                return Ok(());
            };
            match state.db.purge_chat_messages(target_chat_id).await {
                Ok(n) => {
                    send_html_reply(
                        bot,
                        msg.chat.id,
                        Some(msg.id),
                        &format!(
                            "🧹 Wiped <b>{n}</b> buffered message(s) from chat <code>{target_chat_id}</code>."
                        ),
                        None,
                    )
                    .await?;
                }
                Err(err) => {
                    tracing::error!(error = %err, "Admin wipe failed");
                    send_html_reply(bot, msg.chat.id, Some(msg.id), "❌ Wipe failed.", None)
                        .await?;
                }
            }
        }
        "stopall" => {
            let n = state.db.stop_all_chat_sessions().await.unwrap_or(0);
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &format!("🛑 Stopped <b>{n}</b> active continuous <code>/chat</code> session(s)."),
                None,
            )
            .await?;
        }
        "unwatchall" => {
            let n = state.db.disable_all_watch_modes().await.unwrap_or(0);
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &format!("👁 Disabled <code>/watch</code> in <b>{n}</b> group(s)."),
                None,
            )
            .await?;
        }
        "restart" | "reboot" => {
            let who = msg
                .from
                .as_ref()
                .map(crate::bot::handlers::format_user_display)
                .unwrap_or_else(|| "Admin".to_string());
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "🔄 <b>Restarting Cicerone…</b>\n<i>Shutting down gracefully; systemd/Podman will bring the bot back online in ~5 seconds.</i>",
                None,
            )
            .await?;
            state.request_shutdown(format!("Admin restart requested by {who}"));
        }
        "broadcast" => {
            if rest.is_empty() {
                send_html_reply(
                    bot,
                    msg.chat.id,
                    Some(msg.id),
                    "Usage: <code>/admin broadcast &lt;message&gt;</code>",
                    None,
                )
                .await?;
                return Ok(());
            }
            let group_ids = state.db.list_group_chat_ids().await.unwrap_or_default();
            let announcement = format!(
                "📢 <b>Announcement from Cicerone Admin</b>\n\n{}",
                escape_html(rest)
            );
            let mut sent = 0usize;
            let mut failed = 0usize;
            for cid in group_ids {
                match send_html_reply(bot, ChatId(cid), None, &announcement, None).await {
                    Ok(()) => sent += 1,
                    Err(_) => failed += 1,
                }
            }
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &format!("📢 Broadcast complete: <b>{sent}</b> delivered, <b>{failed}</b> failed."),
                None,
            )
            .await?;
        }
        "notify" => {
            let mut notify_parts = rest.splitn(2, char::is_whitespace);
            let target_str = notify_parts.next().unwrap_or("");
            let body = notify_parts.next().unwrap_or("").trim();
            let Ok(target_id) = target_str.parse::<i64>() else {
                send_html_reply(
                    bot,
                    msg.chat.id,
                    Some(msg.id),
                    "Usage: <code>/admin notify &lt;chat_or_user_id&gt; &lt;message&gt;</code>",
                    None,
                )
                .await?;
                return Ok(());
            };
            if body.is_empty() {
                send_html_reply(
                    bot,
                    msg.chat.id,
                    Some(msg.id),
                    "Please provide a message to send.",
                    None,
                )
                .await?;
                return Ok(());
            }
            match send_html_reply(bot, ChatId(target_id), None, &escape_html(body), None).await {
                Ok(()) => {
                    send_html_reply(
                        bot,
                        msg.chat.id,
                        Some(msg.id),
                        &format!("✅ Sent message to <code>{target_id}</code>."),
                        None,
                    )
                    .await?;
                }
                Err(err) => {
                    send_html_reply(
                        bot,
                        msg.chat.id,
                        Some(msg.id),
                        &format!(
                            "❌ Failed to deliver to <code>{target_id}</code>:\n<blockquote>{}</blockquote>",
                            escape_html(&err.to_string())
                        ),
                        None,
                    )
                    .await?;
                }
            }
        }
        _ => {
            let help = "🛠 <b>Admin Toolbox Commands</b>\n\n\
                        • <code>/admin</code> — Interactive control panel\n\
                        • <code>/admin users</code> — Users, API keys &amp; token totals\n\
                        • <code>/admin chats</code> — Tracked groups &amp; modes\n\
                        • <code>/admin errors</code> — Recent error logs (<code>/admin clearerrors</code> to clear)\n\
                        • <code>/admin prune</code> — Prune expired buffered messages\n\
                        • <code>/admin wipe &lt;chat_id&gt;</code> — Wipe buffer for one chat\n\
                        • <code>/admin stopall</code> — Stop all active <code>/chat</code> sessions\n\
                        • <code>/admin unwatchall</code> — Disable <code>/watch</code> in all groups\n\
                        • <code>/admin restart</code> — Gracefully restart the bot container\n\
                        • <code>/admin broadcast &lt;msg&gt;</code> — Announce to all tracked groups\n\
                        • <code>/admin notify &lt;id&gt; &lt;msg&gt;</code> — Send a direct message to one chat/user";
            send_html_reply(bot, msg.chat.id, Some(msg.id), help, None).await?;
        }
    }

    Ok(())
}

pub async fn handle_admin_callback(
    bot: &Bot,
    q: CallbackQuery,
    state: &Arc<AppState>,
    chat_id: ChatId,
    msg_id: MessageId,
    data: &str,
) -> ResponseResult<()> {
    let user_id = q.from.id.0 as i64;
    if !state.config.is_admin(user_id) {
        let _ = bot
            .answer_callback_query(q.id)
            .text("⛔ Admin only.")
            .show_alert(true)
            .await;
        return Ok(());
    }

    match data {
        "adm:refresh" | "adm:panel" => {
            let _ = bot.answer_callback_query(q.id).text("Refreshed").await;
            let html = build_admin_panel_html(state).await;
            let _ = bot
                .edit_message_text(chat_id, msg_id, html)
                .parse_mode(ParseMode::Html)
                .reply_markup(admin_panel_keyboard())
                .await;
        }
        "adm:users" => {
            let _ = bot.answer_callback_query(q.id).text("Loaded users").await;
            let html = build_admin_users_html(state).await;
            let _ = bot
                .edit_message_text(chat_id, msg_id, html)
                .parse_mode(ParseMode::Html)
                .reply_markup(admin_back_keyboard())
                .await;
        }
        "adm:chats" => {
            let _ = bot.answer_callback_query(q.id).text("Loaded chats").await;
            let html = build_admin_chats_html(state).await;
            let _ = bot
                .edit_message_text(chat_id, msg_id, html)
                .parse_mode(ParseMode::Html)
                .reply_markup(admin_back_keyboard())
                .await;
        }
        "adm:errors" => {
            let _ = bot.answer_callback_query(q.id).text("Loaded errors").await;
            let html = build_admin_errors_html(state).await;
            let _ = bot
                .edit_message_text(chat_id, msg_id, html)
                .parse_mode(ParseMode::Html)
                .reply_markup(admin_errors_keyboard())
                .await;
        }
        "adm:clearerrors" => {
            let n = state.db.clear_error_logs().await.unwrap_or(0);
            let _ = bot
                .answer_callback_query(q.id)
                .text(format!("Cleared {n} error log(s)"))
                .await;
            let html = build_admin_errors_html(state).await;
            let _ = bot
                .edit_message_text(chat_id, msg_id, html)
                .parse_mode(ParseMode::Html)
                .reply_markup(admin_errors_keyboard())
                .await;
        }
        "adm:prune" => {
            let n = state
                .db
                .prune_expired_messages(state.config.buffer_max_age_hours)
                .await
                .unwrap_or(0);
            let _ = bot
                .answer_callback_query(q.id)
                .text(format!("Pruned {n} expired message(s)"))
                .await;
            let html = build_admin_panel_html(state).await;
            let _ = bot
                .edit_message_text(chat_id, msg_id, html)
                .parse_mode(ParseMode::Html)
                .reply_markup(admin_panel_keyboard())
                .await;
        }
        "adm:stopall" => {
            let n = state.db.stop_all_chat_sessions().await.unwrap_or(0);
            let _ = bot
                .answer_callback_query(q.id)
                .text(format!("Stopped {n} /chat session(s)"))
                .await;
            let html = build_admin_panel_html(state).await;
            let _ = bot
                .edit_message_text(chat_id, msg_id, html)
                .parse_mode(ParseMode::Html)
                .reply_markup(admin_panel_keyboard())
                .await;
        }
        "adm:unwatchall" => {
            let n = state.db.disable_all_watch_modes().await.unwrap_or(0);
            let _ = bot
                .answer_callback_query(q.id)
                .text(format!("Disabled /watch in {n} group(s)"))
                .await;
            let html = build_admin_panel_html(state).await;
            let _ = bot
                .edit_message_text(chat_id, msg_id, html)
                .parse_mode(ParseMode::Html)
                .reply_markup(admin_panel_keyboard())
                .await;
        }
        "adm:restart" => {
            let _ = bot
                .answer_callback_query(q.id)
                .text("Confirm restart?")
                .await;
            let confirm_kb = InlineKeyboardMarkup::new(vec![vec![
                InlineKeyboardButton::callback("⚠️ Confirm Restart", "adm:restart_confirm"),
                InlineKeyboardButton::callback("✖ Cancel", "adm:panel"),
            ]]);
            let _ = bot
                .edit_message_text(
                    chat_id,
                    msg_id,
                    "⚠️ <b>Confirm Bot Restart</b>\nCicerone will shut down gracefully and restart via systemd/Podman (~5s downtime).",
                )
                .parse_mode(ParseMode::Html)
                .reply_markup(confirm_kb)
                .await;
        }
        "adm:restart_confirm" => {
            let who = crate::bot::handlers::format_user_display(&q.from);
            let _ = bot
                .answer_callback_query(q.id)
                .text("Restarting Cicerone…")
                .await;
            let _ = bot
                .edit_message_text(
                    chat_id,
                    msg_id,
                    "🔄 <b>Restarting Cicerone…</b>\n<i>Shutting down gracefully; systemd/Podman will bring the bot back online in ~5 seconds.</i>",
                )
                .parse_mode(ParseMode::Html)
                .await;
            state.request_shutdown(format!("Admin restart requested by {who}"));
        }
        _ => {
            let _ = bot.answer_callback_query(q.id).await;
        }
    }

    Ok(())
}

async fn build_online_message(state: &Arc<AppState>) -> String {
    let stats = state
        .db
        .get_admin_system_stats(state.config.buffer_max_age_hours)
        .await;

    let mut out = format!(
        "🟢 <b>Cicerone is online</b>\n\n\
         • Bot: <code>@{}</code> (<code>v{VERSION}</code>)\n",
        escape_html(&state.bot_username)
    );

    if let Ok(s) = stats {
        out.push_str(&format!(
            "• Users: <b>{}</b> with keys / <b>{}</b> seen\n\
             • Chats: <b>{}</b> groups (<b>{}</b> total) · active <code>/chat</code>: <b>{}</b> · <code>/watch</code>: <b>{}</b>\n\
             • Buffered messages: <b>{}</b>\n\
             • All-time usage: <code>{}</code> tokens (<code>~${:.4}</code>)\n",
            s.users_with_keys,
            s.total_users,
            s.group_chats,
            s.total_chats,
            s.active_chat_sessions,
            s.active_watch_chats,
            format_int(s.buffered_messages),
            format_int(s.tokens_all_time),
            s.cost_all_time_usd
        ));
    }

    if let Some(url) = &state.config.dashboard_public_url {
        out.push_str(&format!(
            "\n📈 <a href=\"{}\">Open Token Dashboard</a>",
            escape_html_attr(url)
        ));
    }

    out.push_str("\n\n<i>Use the toolbox below or run <code>/admin help</code> anytime.</i>");
    out
}

async fn build_offline_message(state: &Arc<AppState>, reason: &str) -> String {
    let uptime = format_uptime(state.started_at.elapsed().as_secs());
    let stats = state
        .db
        .get_admin_system_stats(state.config.buffer_max_age_hours)
        .await;

    let mut out = format!(
        "🔴 <b>Cicerone is going offline</b>\n\n\
         • Bot: <code>@{}</code> (<code>v{VERSION}</code>)\n\
         • Reason: <code>{}</code>\n\
         • Uptime: <code>{uptime}</code>\n",
        escape_html(&state.bot_username),
        escape_html(reason)
    );

    if let Ok(s) = stats {
        out.push_str(&format!(
            "• Last 24h: <code>{}</code> tokens · {} reqs ({} err) · <code>~${:.4}</code>",
            format_int(s.tokens_24h),
            s.requests_24h,
            s.errors_24h,
            s.cost_24h_usd
        ));
    }

    out
}

async fn build_admin_panel_html(state: &Arc<AppState>) -> String {
    let uptime = format_uptime(state.started_at.elapsed().as_secs());
    let db_ok = if state.db.health_check().await.is_ok() {
        "🟢 OK"
    } else {
        "🔴 ERROR"
    };

    let mut out = format!(
        "🛠 <b>Cicerone Admin Toolbox</b> <i>(v{VERSION})</i>\n\n\
         • Status: <b>Online</b> · DB: {db_ok} · Uptime: <code>{uptime}</code>\n"
    );

    match state
        .db
        .get_admin_system_stats(state.config.buffer_max_age_hours)
        .await
    {
        Ok(s) => {
            out.push_str(&format!(
                "• Users: <b>{}</b> key-holders / <b>{}</b> total\n\
                 • Chats: <b>{}</b> groups (<b>{}</b> total) · <code>/chat</code>: <b>{}</b> · <code>/watch</code>: <b>{}</b>\n\
                 • Buffered messages: <b>{}</b>\n\n\
                 <b>Token Telemetry</b>\n\
                 • Last 24h: <code>{}</code> tokens · {} reqs ({} err) · <code>~${:.4}</code>\n\
                 • All-time: <code>{}</code> tokens · <code>~${:.4}</code>",
                s.users_with_keys,
                s.total_users,
                s.group_chats,
                s.total_chats,
                s.active_chat_sessions,
                s.active_watch_chats,
                format_int(s.buffered_messages),
                format_int(s.tokens_24h),
                s.requests_24h,
                s.errors_24h,
                s.cost_24h_usd,
                format_int(s.tokens_all_time),
                s.cost_all_time_usd
            ));
        }
        Err(err) => {
            out.push_str(&format!(
                "\n⚠️ Failed to read stats: <code>{}</code>",
                escape_html(&err.to_string())
            ));
        }
    }

    if let Some(url) = &state.config.dashboard_public_url {
        out.push_str(&format!(
            "\n\n📈 <a href=\"{}\">Open Token Dashboard</a>",
            escape_html_attr(url)
        ));
    }

    out
}

async fn build_admin_users_html(state: &Arc<AppState>) -> String {
    let rows = state.db.list_admin_users(20).await.unwrap_or_default();
    if rows.is_empty() {
        return "👥 <b>Registered Users</b>\n\nNo users seen yet.".to_string();
    }
    let mut out = format!("👥 <b>Users</b> <i>(top {})</i>\n\n", rows.len());
    for u in rows {
        let who = match &u.username {
            Some(un) if !un.is_empty() => {
                format!("<b>{}</b> (@{})", escape_html(&u.display_name), escape_html(un))
            }
            _ => format!("<b>{}</b>", escape_html(&u.display_name)),
        };
        let key_badge = if u.key_count > 0 {
            format!("🔑×{}", u.key_count)
        } else {
            "—".to_string()
        };
        out.push_str(&format!(
            "• {who} [<code>{}</code>] · {key_badge}\n  <code>{}/{}</code> · <code>{}</code> tok (<code>~${:.4}</code>)\n",
            u.telegram_user_id,
            escape_html(&u.active_provider),
            escape_html(&u.active_model),
            format_int(u.total_tokens),
            u.estimated_cost_usd
        ));
    }
    out
}

async fn build_admin_chats_html(state: &Arc<AppState>) -> String {
    let rows = state
        .db
        .list_admin_chats(state.config.buffer_max_age_hours, 20)
        .await
        .unwrap_or_default();
    if rows.is_empty() {
        return "💬 <b>Tracked Chats</b>\n\nNo chats tracked yet.".to_string();
    }
    let mut out = format!("💬 <b>Tracked Chats</b> <i>(top {})</i>\n\n", rows.len());
    for c in rows {
        let name = c
            .title
            .as_deref()
            .unwrap_or(if c.chat_type == "private" {
                "Private DM"
            } else {
                "Untitled"
            });
        let flags = format!(
            "style:<code>{}</code> · ctx:<code>{}</code>{}{}",
            escape_html(&c.persona),
            escape_html(&c.context_mode),
            if c.chat_active != 0 { " · 💬CHAT" } else { "" },
            if c.watch_enabled != 0 { " · 👁WATCH" } else { "" }
        );
        out.push_str(&format!(
            "• <b>{}</b> [<code>{}</code>] ({} msgs)\n  {flags}\n",
            escape_html(name),
            c.telegram_chat_id,
            c.buffered_count
        ));
    }
    out
}

async fn build_admin_errors_html(state: &Arc<AppState>) -> String {
    let rows = state.db.list_error_logs(10, 0).await.unwrap_or_default();
    if rows.is_empty() {
        return "🚨 <b>Admin Error Log</b>\n\n✅ No errors recorded.".to_string();
    }
    let mut out = format!("🚨 <b>Admin Error Log</b> <i>(latest {})</i>\n\n", rows.len());
    for e in rows {
        let ts = e.created_at.replace('T', " ");
        let ts_short = ts.get(..19).unwrap_or(&ts);
        let code = e.error_code.as_deref().unwrap_or("error");
        let cmd = e.command.as_deref().unwrap_or("-");
        let model_info = match (&e.provider, &e.model) {
            (Some(p), Some(m)) => format!(" · <code>{}/{}</code>", escape_html(p), escape_html(m)),
            (Some(p), None) => format!(" · <code>{}</code>", escape_html(p)),
            _ => String::new(),
        };
        let msg_short: String = e.message.chars().take(220).collect();
        out.push_str(&format!(
            "• <code>{ts_short}</code> [<b>{}</b>] <code>{}</code>{model_info}\n  <blockquote>{}</blockquote>\n",
            escape_html(code),
            escape_html(cmd),
            escape_html(&msg_short)
        ));
    }
    if let Some(url) = &state.config.dashboard_public_url {
        let err_url = format!("{}/admin/errors", url.trim_end_matches('/'));
        out.push_str(&format!(
            "\n📋 <a href=\"{}\">Open Full Admin Error Log Page</a>",
            escape_html_attr(&err_url)
        ));
    }
    out
}

fn admin_panel_keyboard() -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new(vec![
        vec![
            InlineKeyboardButton::callback("🔄 Refresh", "adm:refresh"),
            InlineKeyboardButton::callback("👥 Users", "adm:users"),
            InlineKeyboardButton::callback("💬 Chats", "adm:chats"),
        ],
        vec![
            InlineKeyboardButton::callback("🚨 Error Logs", "adm:errors"),
            InlineKeyboardButton::callback("🧹 Prune Expired", "adm:prune"),
        ],
        vec![
            InlineKeyboardButton::callback("🛑 Stop All /chat", "adm:stopall"),
            InlineKeyboardButton::callback("👁 Disable All /watch", "adm:unwatchall"),
        ],
        vec![InlineKeyboardButton::callback(
            "🔁 Restart Bot",
            "adm:restart",
        )],
    ])
}

fn admin_errors_keyboard() -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new(vec![vec![
        InlineKeyboardButton::callback("⬅ Back", "adm:panel"),
        InlineKeyboardButton::callback("🔄 Refresh", "adm:errors"),
        InlineKeyboardButton::callback("🧹 Clear Logs", "adm:clearerrors"),
    ]])
}

fn admin_back_keyboard() -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new(vec![vec![
        InlineKeyboardButton::callback("⬅ Back to Panel", "adm:panel"),
        InlineKeyboardButton::callback("🔄 Refresh", "adm:refresh"),
    ]])
}

pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let s = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m {s}s")
    } else {
        format!("{s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_uptime_human_readably() {
        assert_eq!(format_uptime(45), "45s");
        assert_eq!(format_uptime(125), "2m 5s");
        assert_eq!(format_uptime(7320), "2h 2m");
        assert_eq!(format_uptime(90061), "1d 1h 1m");
    }
}
