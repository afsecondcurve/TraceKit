"""TraceKit 本地演示模拟网关（仅标准库，不访问外网、不调用真实模型）。

用途：在没有 API Key 的情况下体验「日志 + 源码联合分析 -> 结构化补丁 -> 审阅应用 -> 撤销」完整流程。
- 监听 127.0.0.1:<port>（默认 18345），仅支持 POST /v1/chat/completions 与 GET /health。
- 若请求体中的源码片段包含 requireUser 的 SQL 行，则返回针对该行的演示补丁；
  否则返回不带补丁的根因说明 JSON（演示「保留结论但不生成补丁」路径）。
- 每次收到请求打印序号，方便验证 TraceKit 的重复分析缓存（输入未变化时不应增加序号）。
"""

import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

REQUEST_COUNT = 0


def build_reply(user_text: str) -> str:
    # 解析 build_user_message 的 === FILE: <rel_path> (第 a–b 行) ===\n<source_code>\n...\n</source_code> 区块
    old_text = None
    new_text = None
    rel_path = None
    cur_path = None
    in_code = False
    for line in user_text.splitlines():
        if line.startswith("=== FILE: ") and line.endswith(" ==="):
            inner = line[len("=== FILE: "):-len(" ===")]
            cur_path = inner.split(" (")[0].strip()
            in_code = False
            continue
        if line == "<source_code>":
            in_code = True
            continue
        if line == "</source_code>":
            in_code = False
            cur_path = None
            continue
        if in_code and cur_path and "$sql" in line and "WHERE email =" in line:
            old_text = line  # 保留原始缩进，确保与文件字节唯一匹配
            new_text = old_text.replace(
                "WHERE email = ' . $this->pdo->quote((string) $userId);",
                "WHERE id = ' . (int) $userId;",
            )
            rel_path = cur_path
            break

    if old_text and new_text and old_text != new_text and rel_path:

        return json.dumps(
            {
                "summary": "查询用户时把数字 user_id 与 email 字段比较，导致查不到用户而抛出 missing 异常。",
                "root_cause": "requireUser() 的 SQL 使用 WHERE email = 匹配数字用户 ID，email 列永远不等于数字字符串，查询返回 false。",
                "confidence": 95,
                "suggestions": [
                    "将 WHERE email 改为 WHERE id 并使用整数绑定参数。",
                    "同时建议改用 PDO prepared statement 绑定参数替代字符串拼接。",
                ],
                "verification": "修复后重新执行下单/用户查询流程并扫描日志，确认不再出现 User ... missing。",
                "patch": {
                    "path": rel_path,
                    "old": old_text,
                    "new": new_text,
                },
            },
            ensure_ascii=False,
        )

    return json.dumps(
        {
            "summary": f"（演示网关）收到 {len(user_text)} 字符的日志与源码上下文，未匹配到演示 SQL 片段，因此不生成自动补丁。",
            "root_cause": "演示网关未在已发送的源码片段中找到 OrderService.php 的 SQL 行。",
            "confidence": 60,
            "suggestions": ["确认工作区源码目录包含 OrderService.php 且日志中带有 OrderService.php:行号。"],
            "verification": "补充源码上下文后再次分析。",
            "patch": None,
        },
        ensure_ascii=False,
    )


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):  # 静默默认访问日志
        pass

    def do_GET(self):
        if self.path.rstrip("/") == "/health":
            payload = json.dumps({"ok": True, "requests": REQUEST_COUNT}).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        self.send_response(404)
        self.end_headers()

    def do_POST(self):
        global REQUEST_COUNT
        if self.path.rstrip("/").endswith("/chat/completions"):
            length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(length)
            try:
                body = json.loads(raw.decode("utf-8"))
                messages = body.get("messages", [])
                user_text = "\n".join(str(m.get("content", "")) for m in messages if m.get("role") == "user")
            except Exception:
                user_text = ""
            REQUEST_COUNT += 1
            print(f"[mock-gateway] request #{REQUEST_COUNT}", flush=True)
            reply = build_reply(user_text)
            payload = json.dumps(
                {"choices": [{"message": {"role": "assistant", "content": reply}}]},
                ensure_ascii=False,
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(payload)
            self.wfile.flush()
            self.close_connection = True
            return
        self.send_response(404)
        self.end_headers()


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 18345
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    print(f"[mock-gateway] listening on http://127.0.0.1:{port}/v1", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
