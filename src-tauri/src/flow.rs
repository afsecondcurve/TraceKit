pub const STATUSES: [&str; 9] = [
    "open",
    "applied",
    "verifying",
    "likely_resolved",
    "resolved",
    "ignored",
    "analysis_failed",
    "needs_review",
    "regressed",
];

pub fn valid_status(status: &str) -> bool {
    STATUSES.contains(&status)
}

pub fn label(status: &str) -> &'static str {
    match status {
        "open" => "待确认",
        "applied" => "待部署",
        "verifying" => "待验证",
        "likely_resolved" => "疑似解决",
        "resolved" => "已解决",
        "ignored" => "已忽略",
        "analysis_failed" => "分析失败",
        "needs_review" => "需复核",
        "regressed" => "复发",
        _ => "未知",
    }
}

/// 仅处理用户手动触发的动作；扫描与 AI 结果使用专用入口，避免绕过审阅直接改状态。
pub fn transition(from: &str, action: &str) -> Option<&'static str> {
    if !valid_status(from) {
        return None;
    }
    match (from, action) {
        ("applied", "verify") => Some("verifying"),
        ("likely_resolved", "verify") => Some("verifying"),
        ("likely_resolved", "close") => Some("resolved"),
        ("likely_resolved", "still_present") => Some("regressed"),
        ("verifying", "still_present") => Some("regressed"),
        ("verifying", "undo") => Some("open"),
        (
            "open" | "analysis_failed" | "needs_review" | "regressed" | "likely_resolved",
            "ignore",
        ) => Some("ignored"),
        ("resolved" | "ignored", "reopen") => Some("open"),
        ("open", "apply") => Some("applied"),
        ("applied", "undo") => Some("open"),
        _ => None,
    }
}

pub fn can_analyze(status: &str) -> bool {
    matches!(
        status,
        "open" | "analysis_failed" | "needs_review" | "regressed" | "likely_resolved"
    )
}

/// 扫描摄入真正新增（已去重）日志后的状态变化。
pub fn on_new_occurrences(status: &str) -> &'static str {
    match status {
        "resolved" | "likely_resolved" | "verifying" => "regressed",
        "applied" => "applied",
        "open" => "open",
        "ignored" => "ignored",
        "analysis_failed" => "analysis_failed",
        "needs_review" => "needs_review",
        "regressed" => "regressed",
        _ => "open",
    }
}

/// 扫描完整读至文件尾后的验证推进在 store::ingest 中通过
/// `WHERE status='verifying' AND count=verify_count` 事务原子完成（见 store 验证测试）。

pub fn on_analysis_failure(status: &str) -> &'static str {
    match status {
        "open" | "analysis_failed" | "needs_review" | "regressed" => "analysis_failed",
        "applied" => "applied",
        "verifying" => "verifying",
        "likely_resolved" => "likely_resolved",
        "resolved" => "resolved",
        "ignored" => "ignored",
        _ => "open",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn exhaustive_manual_transitions_match_contract() {
        let mut expected: BTreeMap<(&str, &str), &str> = BTreeMap::new();
        for (s, a, t) in [
            ("applied", "verify", "verifying"),
            ("likely_resolved", "close", "resolved"),
            ("likely_resolved", "still_present", "regressed"),
            ("open", "ignore", "ignored"),
            ("analysis_failed", "ignore", "ignored"),
            ("needs_review", "ignore", "ignored"),
            ("regressed", "ignore", "ignored"),
            ("likely_resolved", "ignore", "ignored"),
            ("likely_resolved", "verify", "verifying"),
            ("verifying", "still_present", "regressed"),
            ("verifying", "undo", "open"),
            ("resolved", "reopen", "open"),
            ("ignored", "reopen", "open"),
            ("open", "apply", "applied"),
            ("applied", "undo", "open"),
        ] {
            expected.insert((s, a), t);
        }
        let actions = [
            "verify",
            "close",
            "still_present",
            "ignore",
            "reopen",
            "apply",
            "undo",
        ];
        for s in STATUSES {
            for a in actions {
                assert_eq!(
                    transition(s, a),
                    expected.get(&(s, a)).copied(),
                    "status={s} action={a}"
                );
            }
            assert_eq!(transition(s, "unknown_action"), None);
        }
    }

    #[test]
    fn cannot_skip_review_or_verification_steps() {
        assert_eq!(transition("open", "verify"), None);
        assert_eq!(transition("open", "close"), None);
        assert_eq!(transition("verifying", "close"), None);
        assert_eq!(transition("verifying", "verify"), None);
        assert_eq!(transition("applied", "apply"), None);
        assert_eq!(transition("needs_review", "apply"), None);
        assert_eq!(transition("analysis_failed", "apply"), None);
        assert!(!can_analyze("applied"));
        assert!(!can_analyze("verifying"));
        assert!(!can_analyze("ignored"));
        assert!(can_analyze("needs_review"));
    }

    #[test]
    fn scan_transitions_follow_recurrence_and_completeness() {
        assert_eq!(on_new_occurrences("resolved"), "regressed");
        assert_eq!(on_new_occurrences("likely_resolved"), "regressed");
        assert_eq!(on_new_occurrences("verifying"), "regressed");
        assert_eq!(on_new_occurrences("applied"), "applied");
        assert_eq!(on_new_occurrences("ignored"), "ignored");
    }

    #[test]
    fn analysis_failure_never_touches_flow_states() {
        for s in STATUSES {
            let out = on_analysis_failure(s);
            if matches!(s, "open" | "analysis_failed" | "needs_review" | "regressed") {
                assert_eq!(out, "analysis_failed");
            } else {
                assert_eq!(out, s);
            }
        }
    }
}
