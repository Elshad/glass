#!/usr/bin/env node
// A stand-in for Claude Code's stream-json mode (GLASS_CLAUDE_PATH), for chats.spec.mjs:
// answers `initialize` with a signed-in account; a message makes it stream a reply, ask
// to run a command, and finish once that's answered.

import readline from 'node:readline';

const say = (m) => process.stdout.write(`${JSON.stringify(m)}\n`);
const session = 'fake-session';
let started = false;

readline.createInterface({ input: process.stdin }).on('line', (line) => {
  const m = JSON.parse(line);
  if (m.type === 'control_request' && m.request.subtype === 'initialize') {
    say({ type: 'control_response', response: { subtype: 'success', request_id: m.request_id, response: {
      claude_code_version: '9.9.9',
      account: { email: 'test@example.com', subscriptionType: 'Claude Max', apiProvider: 'firstParty' },
      models: [{ value: 'default', displayName: 'Default (recommended)' }, { value: 'haiku', displayName: 'Haiku' }],
    } } });
  } else if (m.type === 'control_request' && m.request.subtype === 'get_usage') {
    say({ type: 'control_response', response: { subtype: 'success', request_id: m.request_id, response: {
      rate_limits: { five_hour: { utilization: 12, resets_at: '2026-12-04T20:00:00Z' }, seven_day: { utilization: 51, resets_at: '2026-12-08T00:00:00Z' } },
    } } });
  } else if (m.type === 'control_request' && m.request.mode === 'bypassPermissions' && !process.argv.includes('--allow-dangerously-skip-permissions')) {
    // As the real one: full access only if it was allowed at launch.
    say({ type: 'control_response', response: { subtype: 'error', request_id: m.request_id, error: 'Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions' } });
  } else if (m.type === 'control_request' && ['set_permission_mode', 'set_model'].includes(m.request.subtype)) {
    say({ type: 'control_response', response: { subtype: 'success', request_id: m.request_id } });
  } else if (m.type === 'control_request' && m.request.subtype === 'interrupt') {
    say({ type: 'control_response', response: { subtype: 'success', request_id: m.request_id } });
    say({ type: 'result', subtype: 'error_during_execution', is_error: true, result: 'Interrupted', duration_ms: 10 });
  } else if (m.type === 'user') {
    if (!started) {
      started = true;
      // As the real one: the MCP servers it was given, and whether they started.
      const i = process.argv.indexOf('--mcp-config');
      const given = i > 0 ? Object.keys(JSON.parse(process.argv[i + 1]).mcpServers) : [];
      const mcp_servers = given.map((name) => ({ name, status: 'connected', source: 'dynamic' }));
      say({ type: 'system', subtype: 'init', session_id: session, model: 'claude-test-1', cwd: process.cwd(), mcp_servers });
    }
    const text = m.message.content;
    for (const piece of ['Looking ', 'into it.']) {
      say({ type: 'stream_event', event: { type: 'content_block_delta', delta: { type: 'text_delta', text: piece } }, parent_tool_use_id: null });
    }
    say({ type: 'assistant', message: { content: [{ type: 'text', text: 'Looking into it.' }, { type: 'tool_use', id: 't1', name: 'Bash', input: { command: `echo ${JSON.stringify(text)}` } }] }, parent_tool_use_id: null });
    say({ type: 'control_request', request_id: 'ask-1', request: { subtype: 'can_use_tool', tool_name: 'Bash', description: 'Say it back', input: { command: `echo ${JSON.stringify(text)}` } } });
  } else if (m.type === 'control_response' && m.response.request_id === 'ask-1') {
    const allowed = m.response.response.behavior === 'allow';
    say({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 't1', content: allowed ? 'said-it-back' : m.response.response.message, is_error: !allowed }] }, parent_tool_use_id: null });
    say({ type: 'assistant', message: { content: [{ type: 'text', text: allowed ? 'All **done**, from `' + process.cwd() + '`.' : 'Okay, I won’t.' }] }, parent_tool_use_id: null });
    say({ type: 'result', subtype: 'success', is_error: false, total_cost_usd: 0.25, duration_ms: 3200, session_id: session });
  }
});
