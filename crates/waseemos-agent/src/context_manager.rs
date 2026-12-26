//! One source of truth for approximate context accounting and live reports.
use crate::{context_guard::ContextWindowGuard, skills::SkillRuntime};
use serde::{Deserialize, Serialize};
use waseemos_types::{message::ChatMessage, tool::ToolDefinition, WaseemError};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextStatus {
    Safe,
    Warning,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextReport {
    pub capacity_tokens: usize,
    pub estimated_total_tokens: usize,
    pub estimated_system_tokens: usize,
    pub estimated_tool_tokens: usize,
    pub estimated_history_tokens: usize,
    pub fixed_overhead_tokens: usize,
    pub available_tokens: usize,
    pub utilization_percent: f64,
    pub system_prompt_bytes: usize,
    pub tool_schema_bytes: usize,
    pub history_bytes: usize,
    pub active_skill_bytes: usize,
    pub skill_budget_bytes: usize,
    pub active_skills: Vec<crate::skills::ActiveSkillUsage>,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub provider_input_tokens: Option<u64>,
    pub provider_output_tokens: Option<u64>,
    pub status: ContextStatus,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ReportedUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

pub struct ContextManager {
    capacity_tokens: usize,
}

impl ContextManager {
    pub fn new(capacity_tokens: usize) -> Self {
        Self { capacity_tokens }
    }

    /// Compact history first, then report the exact strings and schemas that
    /// will be sent. Token counts remain explicitly approximate until the
    /// provider reports actual usage.
    pub fn prepare(
        &self,
        system: &str,
        tools: &[ToolDefinition],
        messages: &[ChatMessage],
        skills: Option<&SkillRuntime>,
    ) -> Result<(Vec<ChatMessage>, ContextReport), WaseemError> {
        let request_messages =
            crate::context_guard::budget_history(system, tools, messages, self.capacity_tokens)?;
        let skills = skills.map(SkillRuntime::report).transpose()?;
        let report = self.report_for(
            system,
            tools,
            &request_messages,
            skills,
            ReportedUsage::default(),
        )?;
        Ok((request_messages, report))
    }

    pub fn report_for(
        &self,
        system: &str,
        tools: &[ToolDefinition],
        messages: &[ChatMessage],
        skills: Option<crate::skills::SkillRuntimeReport>,
        usage: ReportedUsage,
    ) -> Result<ContextReport, WaseemError> {
        let tool_json = serde_json::to_string(tools)?;
        let history_json = serde_json::to_string(messages)?;
        let estimated_system_tokens = ContextWindowGuard::estimate_tokens(system);
        let estimated_tool_tokens = ContextWindowGuard::estimate_tokens(&tool_json);
        let estimated_history_tokens = ContextWindowGuard::estimate_tokens(&history_json);
        let fixed_overhead_tokens = 256;
        let estimated_total_tokens = estimated_system_tokens
            .saturating_add(estimated_tool_tokens)
            .saturating_add(estimated_history_tokens)
            .saturating_add(fixed_overhead_tokens);
        let available_tokens = self.capacity_tokens.saturating_sub(estimated_total_tokens);
        let utilization_percent = if self.capacity_tokens == 0 {
            100.0
        } else {
            (estimated_total_tokens as f64 / self.capacity_tokens as f64 * 100.0).min(100.0)
        };
        let status = if estimated_total_tokens > self.capacity_tokens {
            ContextStatus::Critical
        } else if utilization_percent >= 80.0 {
            ContextStatus::Warning
        } else {
            ContextStatus::Safe
        };
        let (active_skills, active_skill_bytes, skill_budget_bytes, cache_hits, cache_misses) =
            skills.map_or((Vec::new(), 0, 0, 0, 0), |report| {
                (
                    report.active,
                    report.active_prompt_bytes,
                    report.budget_bytes,
                    report.cache.hits,
                    report.cache.misses,
                )
            });
        Ok(ContextReport {
            capacity_tokens: self.capacity_tokens,
            estimated_total_tokens,
            estimated_system_tokens,
            estimated_tool_tokens,
            estimated_history_tokens,
            fixed_overhead_tokens,
            available_tokens,
            utilization_percent,
            system_prompt_bytes: system.len(),
            tool_schema_bytes: tool_json.len(),
            history_bytes: history_json.len(),
            active_skill_bytes,
            skill_budget_bytes,
            active_skills,
            cache_hits,
            cache_misses,
            provider_input_tokens: usage.input_tokens,
            provider_output_tokens: usage.output_tokens,
            status,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_uses_actual_bytes_and_labels_token_estimates() {
        let system = "System instructions";
        let tools = vec![];
        let messages = vec![ChatMessage::user("Current task")];
        let manager = ContextManager::new(4096);
        let report = manager
            .report_for(
                system,
                &tools,
                &messages,
                None,
                ReportedUsage {
                    input_tokens: Some(200),
                    output_tokens: Some(45),
                },
            )
            .unwrap();
        assert_eq!(report.system_prompt_bytes, system.len());
        assert_eq!(report.tool_schema_bytes, 2);
        assert_eq!(report.provider_input_tokens, Some(200));
        assert_eq!(report.provider_output_tokens, Some(45));
        assert_eq!(report.status, ContextStatus::Safe);
        assert!(report.available_tokens > 0);
    }

    #[test]
    fn report_marks_near_capacity_as_warning_and_overflow_as_critical() {
        let manager = ContextManager::new(512);
        let tools = vec![];
        let messages = vec![];
        let warning = manager
            .report_for(
                &"x".repeat(1000),
                &tools,
                &messages,
                None,
                ReportedUsage::default(),
            )
            .unwrap();
        assert_eq!(warning.status, ContextStatus::Warning);
        let critical = manager
            .report_for(
                &"x".repeat(10_000),
                &tools,
                &messages,
                None,
                ReportedUsage::default(),
            )
            .unwrap();
        assert_eq!(critical.status, ContextStatus::Critical);
        assert_eq!(critical.available_tokens, 0);
    }
}
