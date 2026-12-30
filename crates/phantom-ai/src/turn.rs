use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::providers::ProviderId;
use crate::tools::{
    validate_tool_call, ApprovalDecision, ApprovalError, ApprovalGate, ApprovalOutcome,
    ApprovalRequest, ToolCall, ToolName, ToolValidationError, ValidatedToolCall,
};

pub const MAX_AGENT_STEPS: u32 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPhase {
    Idle,
    Running,
    AwaitingApproval,
    Completed,
    Cancelled,
    Error,
}

impl TurnPhase {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Error)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: u64,
}

impl TurnUsage {
    pub fn accumulate(&mut self, delta: TurnUsage) {
        self.input_tokens = self.input_tokens.saturating_add(delta.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(delta.output_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(delta.cached_input_tokens);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnFinishReason {
    Stop,
    ToolCalls,
    Length,
    StepLimitReached,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnConfig {
    pub turn_id: String,
    pub session_id: String,
    pub provider: ProviderId,
    pub model_id: String,
    pub max_steps: u32,
    pub cwd: Option<String>,
}

impl TurnConfig {
    pub fn new(
        turn_id: impl Into<String>,
        session_id: impl Into<String>,
        provider: ProviderId,
        model_id: impl Into<String>,
    ) -> Self {
        Self {
            turn_id: turn_id.into(),
            session_id: session_id.into(),
            provider,
            model_id: model_id.into(),
            max_steps: MAX_AGENT_STEPS,
            cwd: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnEvent {
    TurnStarted {
        provider: ProviderId,
        model_id: String,
        max_steps: u32,
    },
    StepStarted {
        step: u32,
    },
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    ToolCallValidated {
        call_id: String,
        tool: ToolName,
        auto_approved: bool,
    },
    ToolCallRejected {
        call_id: String,
        tool: ToolName,
        reason: String,
    },
    ApprovalRequested {
        request: ApprovalRequest,
    },
    ApprovalResolved {
        request_id: String,
        call_id: String,
        tool: ToolName,
        approved: bool,
        reason: Option<String>,
    },
    ToolResultRecorded {
        call_id: String,
        tool: ToolName,
        ok: bool,
        summary: Option<String>,
    },
    StepFinished {
        step: u32,
        usage: TurnUsage,
    },
    TurnCompleted {
        finish_reason: TurnFinishReason,
        steps_used: u32,
        hit_step_cap: bool,
        usage: TurnUsage,
    },
    TurnCancelled {
        steps_used: u32,
        cancelled_approvals: Vec<String>,
    },
    TurnFailed {
        code: String,
        message: String,
        steps_used: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEventEnvelope {
    pub seq: u64,
    pub session_id: String,
    pub turn_id: String,
    pub phase: TurnPhase,
    pub event: TurnEvent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolSubmission {
    AutoApproved {
        validated: ValidatedToolCall,
        envelope: TurnEventEnvelope,
    },
    AwaitingApproval {
        request: ApprovalRequest,
        envelopes: Vec<TurnEventEnvelope>,
    },
    Rejected {
        error: ToolValidationError,
        envelope: TurnEventEnvelope,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnError {
    InvalidConfig { reason: String },
    InvalidTransition { from: TurnPhase, action: String },
    StepLimitExceeded { max_steps: u32 },
    PendingApprovals { count: usize },
    Approval(ApprovalError),
    UnauthorizedToolExecution { call_id: String },
}

impl fmt::Display for TurnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig { reason } => write!(f, "invalid turn config: {reason}"),
            Self::InvalidTransition { from, action } => {
                write!(f, "invalid turn transition from {from:?} on {action}")
            }
            Self::StepLimitExceeded { max_steps } => {
                write!(f, "agent step limit ({max_steps}) reached")
            }
            Self::PendingApprovals { count } => {
                write!(f, "{count} approval request(s) still pending")
            }
            Self::Approval(err) => err.fmt(f),
            Self::UnauthorizedToolExecution { call_id } => {
                write!(f, "tool call \"{call_id}\" is not authorized to execute")
            }
        }
    }
}

impl std::error::Error for TurnError {}

impl From<ApprovalError> for TurnError {
    fn from(value: ApprovalError) -> Self {
        Self::Approval(value)
    }
}

#[derive(Debug, Clone)]
pub struct TurnMachine {
    config: TurnConfig,
    phase: TurnPhase,
    step: u32,
    next_seq: u64,
    usage: TurnUsage,
    approval_gate: ApprovalGate,
    executable_calls: BTreeMap<String, ToolName>,
}

impl TurnMachine {
    pub fn new(config: TurnConfig) -> Result<Self, TurnError> {
        if config.turn_id.trim().is_empty() {
            return Err(TurnError::InvalidConfig {
                reason: "turn_id must not be empty".to_string(),
            });
        }
        if config.session_id.trim().is_empty() {
            return Err(TurnError::InvalidConfig {
                reason: "session_id must not be empty".to_string(),
            });
        }
        if config.model_id.trim().is_empty() {
            return Err(TurnError::InvalidConfig {
                reason: "model_id must not be empty".to_string(),
            });
        }
        if config.max_steps == 0 || config.max_steps > MAX_AGENT_STEPS {
            return Err(TurnError::InvalidConfig {
                reason: format!("max_steps must be within 1..={MAX_AGENT_STEPS}"),
            });
        }

        Ok(Self {
            config,
            phase: TurnPhase::Idle,
            step: 0,
            next_seq: 1,
            usage: TurnUsage::default(),
            approval_gate: ApprovalGate::new(),
            executable_calls: BTreeMap::new(),
        })
    }

    pub fn config(&self) -> &TurnConfig {
        &self.config
    }

    pub const fn phase(&self) -> TurnPhase {
        self.phase
    }

    pub const fn step(&self) -> u32 {
        self.step
    }

    pub const fn usage(&self) -> TurnUsage {
        self.usage
    }

    pub fn pending_approvals(&self) -> Vec<&ApprovalRequest> {
        self.approval_gate.pending_requests()
    }

    pub fn can_execute_tool(&self, call_id: &str) -> bool {
        self.phase == TurnPhase::Running
            && self.executable_calls.contains_key(call_id)
            && self.approval_gate.can_execute(call_id)
    }

    pub fn start(&mut self) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase != TurnPhase::Idle {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "start".to_string(),
            });
        }
        self.phase = TurnPhase::Running;
        Ok(self.emit(TurnEvent::TurnStarted {
            provider: self.config.provider,
            model_id: self.config.model_id.clone(),
            max_steps: self.config.max_steps,
        }))
    }

    pub fn begin_step(&mut self) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase != TurnPhase::Running {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "begin_step".to_string(),
            });
        }
        let pending = self.approval_gate.pending_count();
        if pending > 0 {
            return Err(TurnError::PendingApprovals { count: pending });
        }
        if self.step >= self.config.max_steps {
            return Err(TurnError::StepLimitExceeded {
                max_steps: self.config.max_steps,
            });
        }
        self.step += 1;
        Ok(self.emit(TurnEvent::StepStarted { step: self.step }))
    }

    pub fn push_text_delta(&mut self, text: impl Into<String>) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase != TurnPhase::Running {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "push_text_delta".to_string(),
            });
        }
        Ok(self.emit(TurnEvent::TextDelta { text: text.into() }))
    }

    pub fn push_reasoning_delta(
        &mut self,
        text: impl Into<String>,
    ) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase != TurnPhase::Running {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "push_reasoning_delta".to_string(),
            });
        }
        Ok(self.emit(TurnEvent::ReasoningDelta { text: text.into() }))
    }

    pub fn submit_tool_call(&mut self, call: ToolCall) -> Result<ToolSubmission, TurnError> {
        if !matches!(self.phase, TurnPhase::Running | TurnPhase::AwaitingApproval) {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "submit_tool_call".to_string(),
            });
        }

        let validated = match validate_tool_call(&call, self.config.cwd.as_deref()) {
            Ok(v) => v,
            Err(error) => {
                let envelope = self.emit(TurnEvent::ToolCallRejected {
                    call_id: call.call_id,
                    tool: call.tool,
                    reason: error.to_string(),
                });
                return Ok(ToolSubmission::Rejected { error, envelope });
            }
        };

        match self.approval_gate.evaluate(&validated)? {
            ApprovalOutcome::AutoApproved => {
                self.executable_calls
                    .insert(validated.call_id.clone(), validated.tool);
                let envelope = self.emit(TurnEvent::ToolCallValidated {
                    call_id: validated.call_id.clone(),
                    tool: validated.tool,
                    auto_approved: true,
                });
                Ok(ToolSubmission::AutoApproved {
                    validated,
                    envelope,
                })
            }
            ApprovalOutcome::RequiresApproval(request) => {
                self.phase = TurnPhase::AwaitingApproval;
                let validated_env = self.emit(TurnEvent::ToolCallValidated {
                    call_id: validated.call_id,
                    tool: validated.tool,
                    auto_approved: false,
                });
                let request_env = self.emit(TurnEvent::ApprovalRequested {
                    request: request.clone(),
                });
                Ok(ToolSubmission::AwaitingApproval {
                    request,
                    envelopes: vec![validated_env, request_env],
                })
            }
        }
    }

    pub fn resolve_approval(
        &mut self,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase != TurnPhase::AwaitingApproval {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "resolve_approval".to_string(),
            });
        }
        let resolution = self.approval_gate.decide(request_id, decision)?;
        let (approved, reason) = match resolution.decision {
            ApprovalDecision::Approve => {
                self.executable_calls
                    .insert(resolution.call_id.clone(), resolution.tool);
                (true, None)
            }
            ApprovalDecision::Deny { reason } => (false, reason),
        };
        if self.approval_gate.pending_count() == 0 {
            self.phase = TurnPhase::Running;
        }
        Ok(self.emit(TurnEvent::ApprovalResolved {
            request_id: resolution.request_id,
            call_id: resolution.call_id,
            tool: resolution.tool,
            approved,
            reason,
        }))
    }

    pub fn record_tool_result(
        &mut self,
        call_id: &str,
        ok: bool,
        summary: Option<String>,
    ) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase != TurnPhase::Running {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "record_tool_result".to_string(),
            });
        }
        if !self.approval_gate.can_execute(call_id) {
            return Err(TurnError::UnauthorizedToolExecution {
                call_id: call_id.to_string(),
            });
        }
        let Some(tool) = self.executable_calls.remove(call_id) else {
            return Err(TurnError::UnauthorizedToolExecution {
                call_id: call_id.to_string(),
            });
        };
        Ok(self.emit(TurnEvent::ToolResultRecorded {
            call_id: call_id.to_string(),
            tool,
            ok,
            summary,
        }))
    }

    pub fn finish_step(&mut self, usage_delta: TurnUsage) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase != TurnPhase::Running || self.step == 0 {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "finish_step".to_string(),
            });
        }
        self.usage.accumulate(usage_delta);
        Ok(self.emit(TurnEvent::StepFinished {
            step: self.step,
            usage: usage_delta,
        }))
    }

    pub fn complete(
        &mut self,
        finish_reason: TurnFinishReason,
    ) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase != TurnPhase::Running {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "complete".to_string(),
            });
        }
        let pending = self.approval_gate.pending_count();
        if pending > 0 {
            return Err(TurnError::PendingApprovals { count: pending });
        }
        self.phase = TurnPhase::Completed;
        let hit_step_cap =
            self.step >= self.config.max_steps || finish_reason == TurnFinishReason::StepLimitReached;
        Ok(self.emit(TurnEvent::TurnCompleted {
            finish_reason,
            steps_used: self.step,
            hit_step_cap,
            usage: self.usage,
        }))
    }

    pub fn cancel(&mut self) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase.is_terminal() {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "cancel".to_string(),
            });
        }
        let cancelled_approvals = self.approval_gate.cancel_all_pending();
        self.executable_calls.clear();
        self.phase = TurnPhase::Cancelled;
        Ok(self.emit(TurnEvent::TurnCancelled {
            steps_used: self.step,
            cancelled_approvals,
        }))
    }

    pub fn fail(
        &mut self,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Result<TurnEventEnvelope, TurnError> {
        if self.phase.is_terminal() {
            return Err(TurnError::InvalidTransition {
                from: self.phase,
                action: "fail".to_string(),
            });
        }
        self.approval_gate.cancel_all_pending();
        self.executable_calls.clear();
        self.phase = TurnPhase::Error;
        Ok(self.emit(TurnEvent::TurnFailed {
            code: code.into(),
            message: message.into(),
            steps_used: self.step,
        }))
    }

    fn emit(&mut self, event: TurnEvent) -> TurnEventEnvelope {
        let seq = self.next_seq;
        self.next_seq += 1;
        TurnEventEnvelope {
            seq,
            session_id: self.config.session_id.clone(),
            turn_id: self.config.turn_id.clone(),
            phase: self.phase,
            event,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn test_config() -> TurnConfig {
        let mut cfg = TurnConfig::new("turn-1", "sess-1", ProviderId::OpenAi, "gpt-5.4-mini");
        cfg.cwd = Some("/workspace".to_string());
        cfg
    }

    #[test]
    fn happy_path_transitions_through_approval_and_completion() {
        let mut tm = TurnMachine::new(test_config()).unwrap();
        assert_eq!(tm.phase(), TurnPhase::Idle);

        let e1 = tm.start().unwrap();
        assert_eq!(e1.seq, 1);
        assert_eq!(tm.phase(), TurnPhase::Running);

        let e2 = tm.begin_step().unwrap();
        assert_eq!(e2.seq, 2);
        assert_eq!(tm.step(), 1);

        let e3 = tm.push_text_delta("Updating file").unwrap();
        assert_eq!(e3.seq, 3);

        let read_sub = tm
            .submit_tool_call(ToolCall {
                call_id: "call-read".into(),
                tool: ToolName::ReadFile,
                arguments: json!({ "path": "src/lib.rs" }),
            })
            .unwrap();
        assert!(matches!(read_sub, ToolSubmission::AutoApproved { .. }));
        assert!(tm.can_execute_tool("call-read"));
        tm.record_tool_result("call-read", true, Some("read 42 lines".into()))
            .unwrap();

        let write_sub = tm
            .submit_tool_call(ToolCall {
                call_id: "call-write".into(),
                tool: ToolName::WriteFile,
                arguments: json!({ "path": "src/lib.rs", "content": "pub fn ok() {}" }),
            })
            .unwrap();
        let req = match write_sub {
            ToolSubmission::AwaitingApproval { request, envelopes } => {
                assert_eq!(envelopes.len(), 2);
                request
            }
            other => panic!("expected AwaitingApproval, got {other:?}"),
        };
        assert_eq!(tm.phase(), TurnPhase::AwaitingApproval);
        assert!(!tm.can_execute_tool("call-write"));

        // Cannot complete or stream text while awaiting approval.
        assert!(matches!(
            tm.complete(TurnFinishReason::Stop),
            Err(TurnError::InvalidTransition {
                from: TurnPhase::AwaitingApproval,
                ..
            })
        ));
        assert!(matches!(
            tm.push_text_delta("premature"),
            Err(TurnError::InvalidTransition {
                from: TurnPhase::AwaitingApproval,
                ..
            })
        ));

        let resolved = tm
            .resolve_approval(&req.request_id, ApprovalDecision::Approve)
            .unwrap();
        assert_eq!(resolved.phase, TurnPhase::Running);
        assert_eq!(tm.phase(), TurnPhase::Running);
        assert!(tm.can_execute_tool("call-write"));

        tm.record_tool_result("call-write", true, Some("written".into()))
            .unwrap();
        tm.finish_step(TurnUsage {
            input_tokens: 1200,
            output_tokens: 300,
            cached_input_tokens: 400,
        })
        .unwrap();

        let done = tm.complete(TurnFinishReason::Stop).unwrap();
        assert_eq!(tm.phase(), TurnPhase::Completed);
        assert!(tm.phase().is_terminal());
        assert!(matches!(
            done.event,
            TurnEvent::TurnCompleted {
                finish_reason: TurnFinishReason::Stop,
                steps_used: 1,
                hit_step_cap: false,
                usage: TurnUsage {
                    input_tokens: 1200,
                    output_tokens: 300,
                    cached_input_tokens: 400,
                },
            }
        ));

        // Event envelopes serialize cleanly for WebSocket / Tauri IPC.
        let wire = serde_json::to_string(&done).unwrap();
        let decoded: TurnEventEnvelope = serde_json::from_str(&wire).unwrap();
        assert_eq!(decoded, done);
    }

    #[test]
    fn enforces_max_agent_steps_bound() {
        let mut bad = test_config();
        bad.max_steps = MAX_AGENT_STEPS + 1;
        assert!(matches!(
            TurnMachine::new(bad),
            Err(TurnError::InvalidConfig { .. })
        ));

        let mut cfg = test_config();
        cfg.max_steps = 2;
        let mut tm = TurnMachine::new(cfg).unwrap();
        tm.start().unwrap();
        tm.begin_step().unwrap();
        tm.finish_step(TurnUsage::default()).unwrap();
        tm.begin_step().unwrap();
        tm.finish_step(TurnUsage::default()).unwrap();

        assert_eq!(
            tm.begin_step(),
            Err(TurnError::StepLimitExceeded { max_steps: 2 })
        );
        let done = tm.complete(TurnFinishReason::StepLimitReached).unwrap();
        assert!(matches!(
            done.event,
            TurnEvent::TurnCompleted {
                hit_step_cap: true,
                steps_used: 2,
                ..
            }
        ));
    }

    #[test]
    fn rejected_secret_tool_call_never_enters_approval_or_executes() {
        let mut tm = TurnMachine::new(test_config()).unwrap();
        tm.start().unwrap();
        tm.begin_step().unwrap();

        let sub = tm
            .submit_tool_call(ToolCall {
                call_id: "secret-1".into(),
                tool: ToolName::WriteFile,
                arguments: json!({ "path": ".env", "content": "LEAK=1" }),
            })
            .unwrap();
        assert!(matches!(sub, ToolSubmission::Rejected { .. }));
        assert_eq!(tm.phase(), TurnPhase::Running);
        assert!(!tm.can_execute_tool("secret-1"));
        assert!(matches!(
            tm.record_tool_result("secret-1", true, None),
            Err(TurnError::UnauthorizedToolExecution { .. })
        ));
    }

    #[test]
    fn cancel_and_fail_terminate_turn_and_clear_pending_approvals() {
        let mut tm = TurnMachine::new(test_config()).unwrap();
        tm.start().unwrap();
        tm.begin_step().unwrap();
        let sub = tm
            .submit_tool_call(ToolCall {
                call_id: "cmd-1".into(),
                tool: ToolName::ShellSessionRun,
                arguments: json!({ "command": "cargo test" }),
            })
            .unwrap();
        let req_id = match sub {
            ToolSubmission::AwaitingApproval { request, .. } => request.request_id,
            _ => panic!("expected approval"),
        };

        let cancelled = tm.cancel().unwrap();
        assert_eq!(tm.phase(), TurnPhase::Cancelled);
        assert!(matches!(
            cancelled.event,
            TurnEvent::TurnCancelled {
                ref cancelled_approvals,
                ..
            } if cancelled_approvals == &vec![req_id.clone()]
        ));
        assert!(tm.cancel().is_err());
        assert!(tm.fail("err", "after cancel").is_err());

        let mut tm2 = TurnMachine::new(test_config()).unwrap();
        tm2.start().unwrap();
        let failed = tm2.fail("provider_error", "HTTP 502").unwrap();
        assert_eq!(tm2.phase(), TurnPhase::Error);
        assert!(matches!(
            failed.event,
            TurnEvent::TurnFailed { ref code, .. } if code == "provider_error"
        ));
        assert!(tm2.start().is_err());
    }

    #[test]
    fn parallel_approval_batch_resumes_only_when_all_pending_requests_resolve() {
        let mut tm = TurnMachine::new(test_config()).unwrap();
        tm.start().unwrap();
        tm.begin_step().unwrap();

        let sub1 = tm
            .submit_tool_call(ToolCall {
                call_id: "w1".into(),
                tool: ToolName::WriteFile,
                arguments: json!({ "path": "a.txt", "content": "1" }),
            })
            .unwrap();
        let req1 = match sub1 {
            ToolSubmission::AwaitingApproval { request, .. } => request.request_id,
            _ => panic!("expected approval for w1"),
        };

        let sub2 = tm
            .submit_tool_call(ToolCall {
                call_id: "w2".into(),
                tool: ToolName::CreateDirectory,
                arguments: json!({ "path": "dir" }),
            })
            .unwrap();
        let req2 = match sub2 {
            ToolSubmission::AwaitingApproval { request, .. } => request.request_id,
            _ => panic!("expected approval for w2"),
        };

        assert_eq!(tm.phase(), TurnPhase::AwaitingApproval);
        assert_eq!(tm.pending_approvals().len(), 2);

        let r1 = tm
            .resolve_approval(&req1, ApprovalDecision::Approve)
            .unwrap();
        assert_eq!(r1.phase, TurnPhase::AwaitingApproval);
        assert_eq!(tm.phase(), TurnPhase::AwaitingApproval);
        assert!(!tm.can_execute_tool("w1"), "cannot execute while another approval is still pending");

        let r2 = tm
            .resolve_approval(
                &req2,
                ApprovalDecision::Deny {
                    reason: Some("skip dir".into()),
                },
            )
            .unwrap();
        assert_eq!(r2.phase, TurnPhase::Running);
        assert_eq!(tm.phase(), TurnPhase::Running);
        assert!(tm.can_execute_tool("w1"));
        assert!(!tm.can_execute_tool("w2"));

        tm.record_tool_result("w1", true, None).unwrap();
        assert!(matches!(
            tm.record_tool_result("w1", true, None),
            Err(TurnError::UnauthorizedToolExecution { .. })
        ));
        assert!(matches!(
            tm.record_tool_result("w2", true, None),
            Err(TurnError::UnauthorizedToolExecution { .. })
        ));
    }

    #[test]
    fn rejects_invalid_transitions_and_honors_default_max_agent_steps() {
        let mut tm = TurnMachine::new(test_config()).unwrap();
        assert!(tm.begin_step().is_err());
        assert!(tm.push_text_delta("x").is_err());
        assert!(tm.finish_step(TurnUsage::default()).is_err());
        assert!(tm.complete(TurnFinishReason::Stop).is_err());
        assert!(tm.resolve_approval("apr-1", ApprovalDecision::Approve).is_err());

        tm.start().unwrap();
        assert!(tm.start().is_err());
        assert!(tm.finish_step(TurnUsage::default()).is_err());

        let mut last_seq = 1u64;
        for step in 1..=MAX_AGENT_STEPS {
            let s = tm.begin_step().unwrap();
            assert!(s.seq > last_seq);
            last_seq = s.seq;
            assert_eq!(tm.step(), step);
            let f = tm
                .finish_step(TurnUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    cached_input_tokens: 2,
                })
                .unwrap();
            assert!(f.seq > last_seq);
            last_seq = f.seq;
        }
        assert_eq!(
            tm.begin_step(),
            Err(TurnError::StepLimitExceeded {
                max_steps: MAX_AGENT_STEPS
            })
        );
        assert_eq!(
            tm.usage(),
            TurnUsage {
                input_tokens: u64::from(MAX_AGENT_STEPS) * 10,
                output_tokens: u64::from(MAX_AGENT_STEPS) * 5,
                cached_input_tokens: u64::from(MAX_AGENT_STEPS) * 2,
            }
        );
    }
}
