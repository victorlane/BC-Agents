#!/bin/sh
# A tiny stdio MCP server for tests: newline-delimited JSON-RPC with Kaneo-like task tools and canned answers.
# FAKE_MCP_PID: a file to write its process id to. FAKE_MCP_LOG: a file each tools/call request is appended to.
[ -n "${FAKE_MCP_PID:-}" ] && echo $$ > "$FAKE_MCP_PID"
TASK1='{\"id\":\"t1\",\"number\":1,\"title\":\"Fix login\",\"status\":\"to-do\",\"description\":\"Users cannot log in.\",\"assigneeName\":\"victor\",\"labels\":[{\"name\":\"bug\"}]}'
TASK2='{\"id\":\"t2\",\"number\":2,\"title\":\"Write docs\",\"status\":\"in-progress\",\"description\":\"\",\"assigneeName\":\"ana\",\"labels\":[]}'
TASK3='{\"id\":\"t3\",\"number\":3,\"title\":\"Old work\",\"status\":\"done\",\"description\":\"\",\"assigneeName\":\"victor\",\"labels\":[]}'
text() { printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s"}]}}\n' "$1" "$2"; }
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{[^{]*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && continue
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fake-kaneo","version":"1.0"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[' "$id"
      printf '{"name":"list_tasks","description":"List tasks of a project","inputSchema":{"type":"object","properties":{"projectId":{"type":"string"},"status":{"type":"string"}},"required":["projectId"]}},'
      printf '{"name":"get_task","description":"Get a task by ID","inputSchema":{"type":"object","properties":{"taskId":{"type":"string"}},"required":["taskId"]}},'
      printf '{"name":"update_task_status","description":"Update the status of a task","inputSchema":{"type":"object","properties":{"taskId":{"type":"string"},"status":{"type":"string"}},"required":["taskId","status"]}},'
      printf '{"name":"create_task_comment","description":"Add a comment to a task","inputSchema":{"type":"object","properties":{"taskId":{"type":"string"},"content":{"type":"string"}},"required":["taskId","content"]}}'
      printf ']}}\n' ;;
    *'"method":"tools/call"'*)
      [ -n "${FAKE_MCP_LOG:-}" ] && printf '%s\n' "$line" >> "$FAKE_MCP_LOG"
      case "$line" in
        *'"name":"list_tasks"'*) text "$id" "{\\\"data\\\":[$TASK1,$TASK2,$TASK3],\\\"pagination\\\":{\\\"page\\\":1,\\\"totalPages\\\":1}}" ;;
        *'"name":"get_task"'*'"t2"'*|*'"t2"'*'"name":"get_task"'*) text "$id" "$TASK2" ;;
        *'"name":"get_task"'*) text "$id" "$TASK1" ;;
        *'"name":"update_task_status"'*|*'"name":"create_task_comment"'*) text "$id" "ok" ;;
        *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"no such tool"}}\n' "$id" ;;
      esac ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$id" ;;
  esac
done
