"""Offline reproduction of the headless output-limit terminal gap."""
import importlib.util
import json
import os
from pathlib import Path
import sys
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("task_runner", HERE / "runner.py")
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", "0")))
        payload = {"id": "local-output-limit", "object": "chat.completion.chunk",
                   "choices": [{"index": 0, "delta": {"content": "truncated"},
                                "finish_reason": "length"}],
                   "usage": {"prompt_tokens": 20, "completion_tokens": 8, "total_tokens": 28}}
        body = ("data: " + json.dumps(payload) + "\n\ndata: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


if __name__ == "__main__":
    server = HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    root = runner.RUN / "headless-probe/workspace"
    root.mkdir(parents=True, exist_ok=False)
    env = runner.safe_test_env()
    env.pop("AGENT_DEMO", None)
    env.update(OPENAI_API_KEY="local-test-placeholder",
               OPENAI_BASE_URL=f"http://127.0.0.1:{server.server_port}/v1",
               OPENAI_MODEL="local-output-limit", OPENAI_API_PROTOCOL="chat",
               OPENAI_MAX_OUTPUT_TOKENS="8", AGENT_PYTHON=str(runner.walk.PYTHON))
    try:
        runner.walk.PROMPTS["a"] = "Return a brief greeting. No tools needed."
        result = runner.walk.run_segment(root, "a", "probe", env,
                                         "local-test-placeholder", 2, 3)
        print(json.dumps({"exit_code": result["exit_code"],
                          "session_end": result["metrics"]["session_end"],
                          "wall_ms": result["wall_ms"]}))
    finally:
        server.shutdown()
