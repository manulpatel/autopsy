//! A Model Context Protocol (MCP) server over stdio, so an AI agent such as Kiro can
//! investigate a `.autopsy` bundle and have its postmortem CHECKED (spec 10, R6).
//!
//! MCP in one paragraph. The agent starts this program and talks to it on stdin and
//! stdout, one JSON-RPC 2.0 message per line. It asks what tools exist (`tools/list`),
//! calls one (`tools/call`), and gets text back. The server never decides anything: every
//! number comes from the deterministic engine in `autopsy-core`, and the agent has no
//! authority over the verdict. That is the whole product idea, so the surface is small and
//! READ-ONLY: the bundle is fixed when the server starts, and no tool writes a file.
//!
//! Why hand-written and not the `rmcp` SDK: the part of the protocol an agent needs here is
//! seven methods and about 250 lines, it adds no dependency, and every byte of it is tested
//! with a real round trip. `rmcp` is the right choice for a larger server.
//!
//! Rules this file keeps (tech.md): no `unwrap`/`expect`, every input is bounded (a line is
//! at most `MAX_LINE_BYTES`, a tool answer at most `MAX_ANSWER_BYTES`), stdout carries ONLY
//! protocol messages (diagnostics go to stderr), and the output order is deterministic.
use std::io::{BufRead, Read, Write};

use autopsy_core::analysis::{Report, ServiceStatus};
use autopsy_core::claims::{ClaimResult, Status};
use autopsy_core::{analyze, check_postmortem, parse_postmortem, Bundle, ServiceId, WordingStatus};
use serde_json::{json, Value};

/// Longest accepted request line. A postmortem is at most 1 MiB, plus the envelope.
pub const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
/// Longest tool answer we send back. Reports are already capped, this is a backstop.
pub const MAX_ANSWER_BYTES: usize = 120 * 1024;

const SUPPORTED_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
const LATEST_VERSION: &str = "2025-11-25";

// JSON-RPC 2.0 error codes.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// One bundle, analysed once, answering questions about it.
pub struct Server {
    bundle: Bundle,
    report: Report,
    name: String,
}

impl Server {
    /// `name` is only used in the instructions the agent reads (the file name).
    pub fn new(bundle: Bundle, name: &str) -> Self {
        let report = analyze(&bundle, &[]);
        Self {
            bundle,
            report,
            name: name.to_owned(),
        }
    }

    /// One request line in, at most one response line out. Notifications get none.
    pub fn handle_line(&self, line: &str) -> Option<String> {
        let message: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                return Some(error_reply(
                    &Value::Null,
                    PARSE_ERROR,
                    &format!("invalid JSON: {e}"),
                ))
            }
        };
        let Some(object) = message.as_object() else {
            // MCP removed JSON-RPC batches (arrays); a bare value is not a request either.
            return Some(error_reply(
                &Value::Null,
                INVALID_REQUEST,
                "send one JSON-RPC object per line (batches are not supported)",
            ));
        };
        let id = object.get("id").cloned();
        let method = object.get("method").and_then(Value::as_str);
        let (Some(method), Some(id)) = (method, id) else {
            // No id: a notification (`notifications/initialized`, `notifications/cancelled`).
            // JSON-RPC says a notification is never answered, even when it is unknown.
            if method.is_some() {
                return None;
            }
            return Some(error_reply(
                &Value::Null,
                INVALID_REQUEST,
                "a request needs a \"method\" and an \"id\"",
            ));
        };
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        let outcome = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tool_list() })),
            "tools/call" => self.call_tool(&params),
            "prompts/list" => Ok(json!({ "prompts": [prompt_description()] })),
            "prompts/get" => self.get_prompt(&params),
            other => Err((METHOD_NOT_FOUND, format!("unknown method: {other}"))),
        };
        Some(match outcome {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
            Err((code, text)) => error_reply(&id, code, &text),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        // Echo the client's protocol version when we know it, else offer our latest.
        let version = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .filter(|v| SUPPORTED_VERSIONS.contains(v))
            .unwrap_or(LATEST_VERSION);
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": {}, "prompts": {} },
            "serverInfo": { "name": "autopsy", "version": env!("CARGO_PKG_VERSION") },
            "instructions": format!(
                "Autopsy has loaded the incident bundle \"{}\". Every number these tools return was \
                 computed by a deterministic engine; you decide nothing about the ranking. \
                 Use the `write_postmortem` prompt for the whole workflow: investigate, write \
                 structured claims, run `check_postmortem`, fix or drop every claim that is not supported.",
                self.name
            ),
        })
    }

    fn call_tool(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or((INVALID_PARAMS, "tools/call needs a \"name\"".to_owned()))?;
        let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
        let answer = match name {
            "get_incident_summary" => Ok(self.incident_summary()),
            "inspect_service" => self.inspect_service(&arguments),
            "list_changes" => Ok(self.list_changes()),
            "check_postmortem" => self.check(&arguments),
            other => return Err((INVALID_PARAMS, format!("unknown tool: {other}"))),
        };
        // A mistake in the ARGUMENTS is the agent's to fix, so it is a tool result flagged as an
        // error (the agent reads it and retries), not a protocol error.
        Ok(match answer {
            Ok(value) => text_result(&value.to_string(), false),
            Err(message) => text_result(&message, true),
        })
    }

    // ----- the tools -----

    /// The whole incident on one screen: what broke, when, what changed just before, and
    /// how much to trust it.
    fn incident_summary(&self) -> Value {
        let r = &self.report;
        let sites: Vec<Value> = r
            .sites
            .iter()
            .map(|site| {
                json!({
                    "service": site.service.as_str(),
                    "signal": site.signal,
                    "onset_unix_secs": site.onset.secs(),
                    "steps": site.steps.iter().map(|s| json!({
                        "at_unix_secs": s.at.secs(),
                        "from_per_mille": s.from_per_mille,
                        "to_per_mille": s.to_per_mille,
                        "explained_by": s.explained_by.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                    "best_suspects": site.suspects.iter().take(3).map(|s| json!({
                        "change_id": s.change.as_str(),
                        "description": s.description,
                        "seconds_before_onset": s.seconds_before_onset,
                        "score": s.score,
                        "revert": s.evidence,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let victims: Vec<&str> = r
            .services
            .iter()
            .filter(|s| s.status == ServiceStatus::Anomalous && !s.is_root_candidate)
            .map(|s| s.service.as_str())
            .collect();
        let not_judged: Vec<&str> = r
            .services
            .iter()
            .filter(|s| s.status == ServiceStatus::NoBaseline)
            .map(|s| s.service.as_str())
            .collect();
        json!({
            "bundle": self.name,
            "window": {
                "start_unix_secs": r.window.start.secs(),
                "end_unix_secs": r.window.end.secs(),
                "buckets_of_10s": r.window.bucket_count(),
            },
            "trust": r.judgement,
            "incident_detected": r.incident_onset.is_some(),
            "incident_onset_unix_secs": r.incident_onset.map(|b| b.secs()),
            "fault_sites": sites,
            "affected_but_not_the_cause": victims,
            "services_that_could_not_be_judged": not_judged,
            "top_change_overall": r.ranking.first().map(|c| json!({
                "change_id": c.change.as_str(),
                "service": c.service.as_str(),
                "description": c.description,
                "score": c.score,
            })),
            "notes": r.notes,
            "reminder": "Attribution is a ranked hypothesis with evidence, not proof of causation.",
        })
    }

    /// One service in detail: its numbers before and after, its callers and callees, and
    /// everything the engine concluded about it.
    fn inspect_service(&self, arguments: &Value) -> Result<Value, String> {
        let name = arguments
            .get("service")
            .and_then(Value::as_str)
            .ok_or("inspect_service needs a string argument \"service\"")?;
        let id = ServiceId::new(name);
        let Some(service) = self.report.service(&id) else {
            let known: Vec<&str> = self
                .report
                .services
                .iter()
                .map(|s| s.service.as_str())
                .collect();
            return Err(format!(
                "no service named \"{name}\". Known services: {}",
                known.join(", ")
            ));
        };
        let mut callers: Vec<&str> = Vec::new();
        let mut callees: Vec<&str> = Vec::new();
        for e in self.bundle.edges() {
            if e.edge.callee == id {
                callers.push(e.edge.caller.as_str());
            }
            if e.edge.caller == id {
                callees.push(e.edge.callee.as_str());
            }
        }
        callers.sort_unstable();
        callers.dedup();
        callees.sort_unstable();
        callees.dedup();
        Ok(json!({
            "service": service,
            "calls": callees,
            "called_by": callers,
            "fault_site": self.report.site(&id),
            "error_rate_note": "error_per_mille is errors per 1000 requests: 310 means 31.0%",
        }))
    }

    /// Every recorded change, with what the engine made of it.
    fn list_changes(&self) -> Value {
        let changes: Vec<Value> = self
            .bundle
            .changes()
            .iter()
            .map(|c| {
                let ranked = self.report.ranking.iter().find(|r| r.change == c.id);
                let unranked = self.report.unranked.iter().find(|u| u.change == c.id);
                json!({
                    "change_id": c.id.as_str(),
                    "at_unix_secs": c.at_unix_secs,
                    "services": c.services.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                    "kind": c.kind,
                    "description": c.description,
                    "source": c.source,
                    "undoes": c.reverts.as_ref().map(|r| r.as_str()),
                    "rank_score": ranked.map(|r| r.score),
                    "recovery_after_undo": ranked.map(|r| &r.evidence),
                    "not_a_suspect_because": unranked.map(|u| u.reason),
                })
            })
            .collect();
        json!({ "changes": changes })
    }

    /// Check a postmortem. The verdicts come from the engine, never from the agent.
    fn check(&self, arguments: &Value) -> Result<Value, String> {
        let postmortem = arguments
            .get("postmortem")
            .ok_or("check_postmortem needs an object argument \"postmortem\": {\"title\": ..., \"claims\": [...]}")?;
        let bytes = serde_json::to_vec(postmortem)
            .map_err(|e| format!("could not read the postmortem: {e}"))?;
        let parsed = parse_postmortem(&bytes).map_err(|e| {
            format!("the postmortem is not valid: {e}. Each claim is {{\"text\": sentence, \"check\": {{\"type\": ..., ...}}}}; see the write_postmortem prompt for the claim types.")
        })?;
        let results = check_postmortem(&self.report, &parsed);
        Ok(summarise(&results))
    }

    // ----- the prompt -----

    fn get_prompt(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if name != "write_postmortem" {
            return Err((INVALID_PARAMS, format!("unknown prompt: {name}")));
        }
        Ok(json!({
            "description": prompt_description()["description"],
            "messages": [{
                "role": "user",
                "content": { "type": "text", "text": postmortem_instructions(&self.name) },
            }],
        }))
    }
}

/// Counts and per-claim results, with what to do next.
fn summarise(results: &[ClaimResult]) -> Value {
    let count = |wanted: Status| results.iter().filter(|r| r.status == wanted).count();
    let mismatches = results
        .iter()
        .filter(|r| r.wording.status == WordingStatus::Mismatch)
        .count();
    let supported = count(Status::Supported);
    let all_good = supported == results.len() && mismatches == 0;
    json!({
        "summary": {
            "claims": results.len(),
            "supported": supported,
            "contradicted": count(Status::Contradicted),
            "unverifiable": count(Status::Unverifiable),
            "wording_mismatches": mismatches,
        },
        "claims": results.iter().enumerate().map(|(i, r)| json!({
            "index": i,
            "text": r.text,
            "verdict": r.status,
            "detail": r.detail,
            "wording": r.wording,
        })).collect::<Vec<_>>(),
        "next": if all_good {
            "Every claim is supported and every sentence matches its check. The postmortem is ready."
        } else {
            "Fix or remove every claim that is not \"supported\". For a contradicted claim, read its detail: it \
             contains the numbers the evidence actually shows. Change the claim's check AND its sentence to say \
             the same thing, or drop the claim. Do not argue with a verdict. Then call check_postmortem again."
        },
    })
}

/// A tool answer as MCP text content, cut at `MAX_ANSWER_BYTES` on a character boundary.
fn text_result(text: &str, is_error: bool) -> Value {
    let mut end = text.len().min(MAX_ANSWER_BYTES);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut shown = text[..end].to_owned();
    if end < text.len() {
        shown.push_str("\n[answer cut: it was longer than the limit]");
    }
    json!({ "content": [{ "type": "text", "text": shown }], "isError": is_error })
}

fn error_reply(id: &Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

fn tool_list() -> Value {
    let no_arguments = json!({ "type": "object", "properties": {}, "additionalProperties": false });
    json!([
        {
            "name": "get_incident_summary",
            "description": "Start here. What broke and when (fault sites with onset and steps), which change \
                            most likely caused each, whether undoing it made the service recover, which \
                            services were only affected, which could not be judged, and how much to trust \
                            the analysis (baseline length and confidence).",
            "inputSchema": no_arguments,
            "annotations": { "readOnlyHint": true },
        },
        {
            "name": "inspect_service",
            "description": "One service in detail: error rate and latency before and after the incident, \
                            example failed trace ids, what it calls and who calls it, and its fault-site \
                            analysis if it is one. Use it for every fault site before writing claims.",
            "inputSchema": {
                "type": "object",
                "properties": { "service": { "type": "string", "description": "A service name from get_incident_summary" } },
                "required": ["service"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true },
        },
        {
            "name": "list_changes",
            "description": "Every recorded change (feature flag flips, deploys, config), with where it came \
                            from, which change it undoes, its rank score, and whether the service recovered \
                            after it was undone.",
            "inputSchema": no_arguments,
            "annotations": { "readOnlyHint": true },
        },
        {
            "name": "check_postmortem",
            "description": "Check a postmortem against the evidence. Pass {\"postmortem\": {\"title\": ..., \"claims\": \
                            [{\"text\": sentence, \"check\": {...}}]}}. Each claim comes back supported, contradicted \
                            or unverifiable, with the actual numbers, and a wording check that the sentence says \
                            what its check says. The verdict is deterministic and final.",
            "inputSchema": {
                "type": "object",
                "properties": { "postmortem": { "type": "object", "description": "title and claims, as described in the write_postmortem prompt" } },
                "required": ["postmortem"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true },
        },
    ])
}

fn prompt_description() -> Value {
    json!({
        "name": "write_postmortem",
        "description": "Investigate the loaded incident, write a postmortem as structured claims, check every \
                        claim with the deterministic engine, and correct the ones that fail.",
        "arguments": [],
    })
}

/// The whole workflow, in the words the agent reads.
fn postmortem_instructions(bundle_name: &str) -> String {
    format!(
        r#"You are writing the postmortem for the incident in the bundle "{bundle_name}". A deterministic engine decides what is true. You investigate, you write claims, and the engine checks each one. You have no authority over a verdict.

STEP 1. Investigate with the tools: get_incident_summary first, then inspect_service for each fault site and each affected service you will mention, then list_changes.

STEP 2. Write the postmortem as JSON: {{"title": "...", "claims": [{{"text": "<one plain sentence>", "check": {{...}}}}]}}. Use ONLY these check types, with exactly these fields:
- {{"type": "root_cause", "service": S}}  S is where the incident started.
- {{"type": "fault_site", "service": S}}  S failed on its own (not as a victim). May be true of several services.
- {{"type": "top_change", "change_id": C}}  C is the most likely cause of the whole incident.
- {{"type": "site_cause", "service": S, "change_id": C}}  C is the most likely cause of S's own failure.
- {{"type": "error_rate", "service": S, "phase": "before" | "after", "per_mille": N, "tolerance_per_mille": T}}  S's error rate in that phase. per_mille is errors per 1000 requests: 310 means 31.0%. T is at most 100.
- {{"type": "onset", "service": S, "at_unix_secs": N, "tolerance_secs": T}}  when S started failing. T is at most 60.
- {{"type": "step_rise", "service": S, "change_id": C, "per_mille": N, "tolerance_per_mille": T}}  S's error rate rose by about N after change C.
- {{"type": "recovered_after_revert", "change_id": C}}  C was undone and the service recovered. C is the change that WAS undone, not the one that undid it.

Rules for the sentences: each sentence must state the same service, change id and numbers as its check, in plain words (for example "payment's error rate was about 31.0% after the incident began" for per_mille 310). A separate wording check compares the two and reports a mismatch. Never write a number you did not read in a tool answer. Say plainly when the analysis has low confidence or could not judge a service (the "trust" and "notes" fields). Remember: attribution is a ranked hypothesis with evidence, not proof.

STEP 3. Call check_postmortem with your postmortem. Read every claim's verdict and detail.

STEP 4. For each claim that is "contradicted" or "unverifiable", the detail holds the real numbers. Either correct the claim (check AND sentence, so they still say the same thing) or remove it. Never keep a claim the engine did not support. Call check_postmortem again. Stop when every claim is supported and there are no wording mismatches, or after 3 rounds.

STEP 5. Save the final JSON next to the bundle as <bundle name>.postmortem.json, and report in two or three sentences what was found and which claims you had to correct and why. Showing your corrections is the point: it is what makes the postmortem trustworthy."#
    )
}

/// Serve one session: read request lines from `input`, write response lines to `output`.
///
/// A line longer than `MAX_LINE_BYTES` is refused with an error and discarded up to its
/// newline, so one huge message cannot fill memory and the session continues. MEMORY is
/// bounded (at most one `MAX_LINE_BYTES + 1` buffer, and the discard loop reuses one buffer
/// of the same size); TIME is not, because an endless line is read until it ends. That is
/// the right trade for a stdio pipe owned by the agent that started us.
pub fn serve(
    server: &Server,
    mut input: impl BufRead,
    mut output: impl Write,
) -> std::io::Result<()> {
    let cap = u64::try_from(MAX_LINE_BYTES).unwrap_or(u64::MAX);
    loop {
        let mut line = Vec::new();
        // `take(cap + 1)` stops the read one byte past the limit.
        let read = input
            .by_ref()
            .take(cap.saturating_add(1))
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(()); // end of input: the agent closed the pipe
        }
        let complete = line.last() == Some(&b'\n');
        if !complete && line.len() > MAX_LINE_BYTES {
            // Discard the rest of this over-long line, without keeping it.
            let mut sink = Vec::new();
            loop {
                sink.clear();
                let more = input.by_ref().take(cap).read_until(b'\n', &mut sink)?;
                if more == 0 || sink.last() == Some(&b'\n') {
                    break;
                }
            }
            writeln!(
                output,
                "{}",
                error_reply(&Value::Null, INVALID_REQUEST, "request line is too long")
            )?;
            output.flush()?;
            continue;
        }
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(reply) = server.handle_line(trimmed) {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use autopsy_core::synth::{generate, Scenario, SynthConfig};

    use super::*;

    fn server_for(scenario: Scenario) -> Server {
        let incident = generate(&SynthConfig {
            scenario,
            buckets: 150,
            fault_bucket: 50,
            ..SynthConfig::default()
        })
        .expect("synth");
        Server::new(incident.bundle, "test.autopsy")
    }

    fn ask(server: &Server, request: &Value) -> Value {
        let reply = server.handle_line(&request.to_string()).expect("a reply");
        serde_json::from_str(&reply).expect("the reply is JSON")
    }

    fn call(server: &Server, name: &str, arguments: Value) -> Value {
        ask(
            server,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}),
        )
    }

    /// The text of a tool answer, parsed as JSON.
    fn answer(reply: &Value) -> Value {
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        serde_json::from_str(text).expect("the answer is JSON")
    }

    #[test]
    fn initialize_echoes_a_known_version_and_offers_the_latest_otherwise() {
        let server = server_for(Scenario::Single);
        let known = ask(
            &server,
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        );
        assert_eq!(known["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(known["result"]["serverInfo"]["name"], "autopsy");
        assert!(known["result"]["capabilities"]["tools"].is_object());
        let odd = ask(
            &server,
            &json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}),
        );
        assert_eq!(odd["result"]["protocolVersion"], LATEST_VERSION);
        assert_eq!(odd["id"], 2);
    }

    #[test]
    fn notifications_are_never_answered_not_even_unknown_ones() {
        let server = server_for(Scenario::Single);
        assert!(server
            .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none());
        assert!(server
            .handle_line(r#"{"jsonrpc":"2.0","method":"something/odd"}"#)
            .is_none());
    }

    #[test]
    fn bad_input_gets_a_protocol_error_and_never_a_panic() {
        let server = server_for(Scenario::Single);
        let parse = ask(&server, &json!("not an object"));
        assert_eq!(parse["error"]["code"], INVALID_REQUEST);
        let reply: Value =
            serde_json::from_str(&server.handle_line("{not json").expect("reply")).expect("json");
        assert_eq!(reply["error"]["code"], PARSE_ERROR);
        let batch = ask(&server, &json!([{"jsonrpc":"2.0","id":1,"method":"ping"}]));
        assert_eq!(batch["error"]["code"], INVALID_REQUEST);
        let unknown = ask(
            &server,
            &json!({"jsonrpc":"2.0","id":7,"method":"resources/list"}),
        );
        assert_eq!(unknown["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(unknown["id"], 7);
        let no_name = ask(
            &server,
            &json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{}}),
        );
        assert_eq!(no_name["error"]["code"], INVALID_PARAMS);
        let no_tool = call(&server, "delete_everything", json!({}));
        assert_eq!(no_tool["error"]["code"], INVALID_PARAMS);
        // The id is echoed whatever its type.
        let string_id = ask(
            &server,
            &json!({"jsonrpc":"2.0","id":"abc","method":"ping"}),
        );
        assert_eq!(string_id["id"], "abc");
    }

    #[test]
    fn the_tools_are_listed_and_all_of_them_are_read_only() {
        let server = server_for(Scenario::Single);
        let listed = ask(
            &server,
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        );
        let tools = listed["result"]["tools"].as_array().expect("tools");
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(
            names,
            [
                "get_incident_summary",
                "inspect_service",
                "list_changes",
                "check_postmortem"
            ]
        );
        assert!(tools
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true));
        assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object"));
    }

    #[test]
    fn the_summary_names_the_fault_site_its_suspect_and_how_far_to_trust_it() {
        let server = server_for(Scenario::Single);
        let summary = answer(&call(&server, "get_incident_summary", json!({})));
        assert_eq!(summary["incident_detected"], true);
        let sites = summary["fault_sites"].as_array().expect("sites");
        assert_eq!(sites.len(), 1);
        assert!(sites[0]["best_suspects"]
            .as_array()
            .is_some_and(|s| !s.is_empty()));
        assert_eq!(summary["trust"]["confidence"], "high");
        assert!(summary["reminder"]
            .as_str()
            .is_some_and(|r| r.contains("not proof")));
    }

    #[test]
    fn inspecting_a_service_works_and_an_unknown_one_lists_the_real_names() {
        let server = server_for(Scenario::Single);
        let summary = answer(&call(&server, "get_incident_summary", json!({})));
        let site = summary["fault_sites"][0]["service"]
            .as_str()
            .expect("service")
            .to_owned();
        let detail = answer(&call(&server, "inspect_service", json!({"service": site})));
        assert_eq!(detail["service"]["service"], site.as_str());
        assert!(detail["fault_site"].is_object());
        let missing = call(&server, "inspect_service", json!({"service": "nope"}));
        assert_eq!(missing["result"]["isError"], true);
        let text = missing["result"]["content"][0]["text"]
            .as_str()
            .expect("text");
        assert!(text.contains("Known services") && text.contains(&site));
        let wrong = call(&server, "inspect_service", json!({"service": 5}));
        assert_eq!(wrong["result"]["isError"], true);
    }

    #[test]
    fn list_changes_shows_each_change_with_its_source_and_undo_link() {
        let server = server_for(Scenario::RevertedFull);
        let listed = answer(&call(&server, "list_changes", json!({})));
        let changes = listed["changes"].as_array().expect("changes");
        assert!(changes.len() >= 3);
        assert!(changes.iter().any(|c| c["undoes"].is_string()));
        assert!(changes
            .iter()
            .all(|c| c["change_id"].is_string() && c["description"].is_string()));
    }

    /// The pitch, end to end: a lying postmortem is caught by the engine, the agent corrects
    /// itself from the numbers in the detail, and the corrected one passes.
    #[test]
    fn a_wrong_claim_is_contradicted_and_the_correction_is_supported() {
        let server = server_for(Scenario::Single);
        let summary = answer(&call(&server, "get_incident_summary", json!({})));
        let site = summary["fault_sites"][0]["service"]
            .as_str()
            .expect("service")
            .to_owned();
        let cause = summary["fault_sites"][0]["best_suspects"][0]["change_id"]
            .as_str()
            .expect("change")
            .to_owned();
        // Round 1: blame a service that was only a victim, and give the right cause.
        let first = json!({"postmortem": {"title": "t", "claims": [
            {"text": format!("{site} broke on its own."), "check": {"type": "fault_site", "service": site}},
            {"text": "catalog broke on its own.", "check": {"type": "fault_site", "service": "catalog"}},
            {"text": format!("{cause} is the most likely cause."), "check": {"type": "top_change", "change_id": cause}},
        ]}});
        let r1 = answer(&call(&server, "check_postmortem", first));
        assert_eq!(r1["summary"]["supported"], 2);
        assert_eq!(r1["summary"]["contradicted"], 1);
        assert!(r1["next"]
            .as_str()
            .is_some_and(|n| n.contains("Fix or remove")));
        let bad = r1["claims"]
            .as_array()
            .expect("claims")
            .iter()
            .find(|c| c["verdict"] != "supported")
            .expect("one bad claim");
        assert_eq!(bad["index"], 1);
        assert!(bad["detail"].as_str().is_some_and(|d| !d.is_empty()));
        // Round 2: the agent drops the claim the evidence contradicted.
        let second = json!({"postmortem": {"title": "t", "claims": [
            {"text": format!("{site} broke on its own."), "check": {"type": "fault_site", "service": site}},
            {"text": format!("{cause} is the most likely cause."), "check": {"type": "top_change", "change_id": cause}},
        ]}});
        let r2 = answer(&call(&server, "check_postmortem", second));
        assert_eq!(r2["summary"]["supported"], 2);
        assert_eq!(r2["summary"]["contradicted"], 0);
        assert!(r2["next"].as_str().is_some_and(|n| n.contains("ready")));
    }

    #[test]
    fn a_sentence_that_says_something_else_is_flagged_even_when_the_check_is_right() {
        let server = server_for(Scenario::Single);
        let summary = answer(&call(&server, "get_incident_summary", json!({})));
        let site = summary["fault_sites"][0]["service"]
            .as_str()
            .expect("service")
            .to_owned();
        let pm = json!({"postmortem": {"title": "t", "claims": [
            {"text": format!("{site}'s error rate was about 99.0% after the incident."),
             "check": {"type": "error_rate", "service": site, "phase": "after", "per_mille": 300, "tolerance_per_mille": 100}},
        ]}});
        let r = answer(&call(&server, "check_postmortem", pm));
        assert_eq!(r["summary"]["wording_mismatches"], 1);
        assert!(r["next"]
            .as_str()
            .is_some_and(|n| n.contains("Fix or remove")));
    }

    #[test]
    fn a_malformed_postmortem_is_a_readable_tool_error_not_a_crash() {
        let server = server_for(Scenario::Single);
        for bad in [
            json!({}),
            json!({"postmortem": 5}),
            json!({"postmortem": {"title": "t", "claims": [{"text": "x", "check": {"type": "magic"}}]}}),
        ] {
            let reply = call(&server, "check_postmortem", bad);
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            assert!(reply["result"]["content"][0]["text"]
                .as_str()
                .is_some_and(|t| !t.is_empty()));
        }
    }

    #[test]
    fn the_prompt_holds_the_whole_loop_and_names_every_claim_type() {
        let server = server_for(Scenario::Single);
        let listed = ask(
            &server,
            &json!({"jsonrpc":"2.0","id":1,"method":"prompts/list"}),
        );
        assert_eq!(listed["result"]["prompts"][0]["name"], "write_postmortem");
        let got = ask(
            &server,
            &json!({"jsonrpc":"2.0","id":2,"method":"prompts/get","params":{"name":"write_postmortem"}}),
        );
        let text = got["result"]["messages"][0]["content"]["text"]
            .as_str()
            .expect("text");
        for needed in [
            "get_incident_summary",
            "check_postmortem",
            "contradicted",
            "root_cause",
            "fault_site",
            "top_change",
            "site_cause",
            "error_rate",
            "onset",
            "step_rise",
            "recovered_after_revert",
            "not proof",
            "test.autopsy",
        ] {
            assert!(text.contains(needed), "the prompt must mention {needed}");
        }
        let missing = ask(
            &server,
            &json!({"jsonrpc":"2.0","id":3,"method":"prompts/get","params":{"name":"nope"}}),
        );
        assert_eq!(missing["error"]["code"], INVALID_PARAMS);
    }

    /// The claim types the prompt tells the agent about must be exactly the ones the engine
    /// accepts, or the agent is taught a format that fails. Parse one example of each.
    #[test]
    fn every_claim_type_in_the_prompt_is_one_the_engine_parses() {
        let examples = [
            r#"{"type":"root_cause","service":"s"}"#,
            r#"{"type":"fault_site","service":"s"}"#,
            r#"{"type":"top_change","change_id":"chg-1"}"#,
            r#"{"type":"site_cause","service":"s","change_id":"chg-1"}"#,
            r#"{"type":"error_rate","service":"s","phase":"before","per_mille":10,"tolerance_per_mille":5}"#,
            r#"{"type":"onset","service":"s","at_unix_secs":1700000000,"tolerance_secs":30}"#,
            r#"{"type":"step_rise","service":"s","change_id":"chg-1","per_mille":150,"tolerance_per_mille":50}"#,
            r#"{"type":"recovered_after_revert","change_id":"chg-1"}"#,
        ];
        for example in examples {
            let text = format!(r#"{{"title":"t","claims":[{{"text":"x","check":{example}}}]}}"#);
            assert!(parse_postmortem(text.as_bytes()).is_ok(), "{example}");
        }
    }

    #[test]
    fn a_long_answer_is_cut_on_a_character_boundary() {
        let long = "é".repeat(MAX_ANSWER_BYTES);
        let result = text_result(&long, false);
        let shown = result["content"][0]["text"].as_str().expect("text");
        assert!(shown.len() <= MAX_ANSWER_BYTES + 64);
        assert!(shown.ends_with("limit]"));
    }

    // ----- the session loop -----

    fn session(server: &Server, input: &str) -> Vec<Value> {
        let mut out = Vec::new();
        serve(
            server,
            std::io::Cursor::new(input.as_bytes().to_vec()),
            &mut out,
        )
        .expect("serve");
        String::from_utf8(out)
            .expect("utf8")
            .lines()
            .map(|l| serde_json::from_str(l).expect("each output line is JSON"))
            .collect()
    }

    #[test]
    fn a_session_answers_requests_in_order_skips_blank_lines_and_ends_at_end_of_input() {
        let server = server_for(Scenario::Single);
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#, // no final newline
        );
        let replies = session(&server, input);
        let ids: Vec<i64> = replies.iter().filter_map(|r| r["id"].as_i64()).collect();
        assert_eq!(ids, [1, 2, 3]);
        assert_eq!(
            replies.len(),
            3,
            "the notification and the blank line get no reply"
        );
    }

    #[test]
    fn a_line_over_the_limit_is_refused_and_the_session_carries_on() {
        let server = server_for(Scenario::Single);
        let huge = "x".repeat(MAX_LINE_BYTES + 1000);
        let input = format!(
            "{huge}\n{}\n",
            r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#
        );
        let replies = session(&server, &input);
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["error"]["code"], INVALID_REQUEST);
        assert_eq!(replies[1]["id"], 9);
    }
}
