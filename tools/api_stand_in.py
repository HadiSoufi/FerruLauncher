"""A local stand-in for the Anthropic Messages API and OpenAI-compatible chat completions,
for testing answers in the test copy.

    python tools/api_stand_in.py PORT REQUEST_LOG

Answers POST /v1/messages in Anthropic's event format and POST /v1/chat/completions in
OpenAI's server-sent events, and appends each request body to REQUEST_LOG as one JSON
line. The question decides the reply:

    no credential header   -> 401 authentication_error
    contains "fail-auth"   -> 401 authentication_error
    contains "fail-credit" -> 400 invalid_request_error about the credit balance
    contains "fail-busy"   -> 529 overloaded_error (503 for chat completions)
    contains "fail-model"  -> 404, no such model (chat completions)
    contains "fail-stream" -> two words, then an error inside the stream (chat completions)
    contains "refuse"      -> a few words, then stop reason "refusal"
    contains "long"        -> forty sentences, to overflow the card
    contains "slow"        -> each word 0.3 s apart (otherwise 0.02 s)
    anything else          -> "Stand-in answer to: <question>"

Then run the test copy with ANTHROPIC_BASE_URL=http://127.0.0.1:PORT and
OPENAI_BASE_URL=http://127.0.0.1:PORT/v1, and LAUNCHER_TEST_API_KEY=<a made-up key>
unless the test saves one in the settings page.
"""
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def question_of(body):
    message = body["messages"][-1]
    content = message["content"]
    if isinstance(content, str):
        return content
    return " ".join(block.get("text", "") for block in content if block.get("type") == "text")


class StandIn(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send_error_reply(self, status, error_type, message):
        body = json.dumps({"type": "error", "error": {"type": error_type, "message": message},
                           "request_id": "req_stand_in"}).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("request-id", "req_stand_in")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def event(self, name, data):
        chunk = f"event: {name}\ndata: {json.dumps(data)}\n\n".encode()
        self.wfile.write(f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n")
        self.wfile.flush()

    def do_POST(self):
        length = int(self.headers.get("content-length", 0))
        body = json.loads(self.rfile.read(length) or b"{}")
        with open(REQUEST_LOG, "a", encoding="utf-8") as log:
            # The test copy's keys are made-up test values, so the log records them.
            log.write(json.dumps({"path": self.path, "x-api-key": self.headers.get("x-api-key"),
                                  "authorization": self.headers.get("authorization"), "body": body}) + "\n")
        path = self.path.split("?")[0]
        if path == "/v1/chat/completions":
            return self.chat_completions(body)
        if path != "/v1/messages":
            return self.send_error_reply(404, "not_found_error", f"stand-in has no {self.path}")
        if not body.get("stream"):
            return self.send_error_reply(400, "invalid_request_error", "stand-in only streams")
        question = question_of(body)
        if not (self.headers.get("x-api-key") or self.headers.get("authorization")):
            return self.send_error_reply(401, "authentication_error", "stand-in got no credential header")
        if "fail-auth" in question:
            return self.send_error_reply(401, "authentication_error", "invalid x-api-key")
        if "fail-credit" in question:
            return self.send_error_reply(400, "invalid_request_error",
                                         "Your credit balance is too low to access the Anthropic API.")
        if "fail-busy" in question:
            return self.send_error_reply(529, "overloaded_error", "Overloaded")

        if "long" in question:
            words = " ".join(f"Sentence {n} of a long stand-in answer." for n in range(1, 41)).split(" ")
        elif "refuse" in question:
            words = "I started to".split(" ")
        else:
            words = f"Stand-in answer to: {question}".split(" ")
        stop_reason = "refusal" if "refuse" in question else "end_turn"
        delay = 0.3 if "slow" in question else 0.02

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("request-id", "req_stand_in")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        self.event("message_start", {"type": "message_start", "message": {
            "id": "msg_stand_in", "type": "message", "role": "assistant", "model": body.get("model"),
            "content": [], "stop_reason": None, "stop_sequence": None,
            "usage": {"input_tokens": 30, "output_tokens": 1}}})
        self.event("content_block_start", {"type": "content_block_start", "index": 0,
                                           "content_block": {"type": "text", "text": ""}})
        self.event("ping", {"type": "ping"})
        for i, word in enumerate(words):
            time.sleep(delay)
            self.event("content_block_delta", {"type": "content_block_delta", "index": 0,
                                               "delta": {"type": "text_delta", "text": word if i == 0 else " " + word}})
        self.event("content_block_stop", {"type": "content_block_stop", "index": 0})
        self.event("message_delta", {"type": "message_delta", "delta": {"stop_reason": stop_reason, "stop_sequence": None},
                                     "usage": {"output_tokens": len(words)}})
        self.event("message_stop", {"type": "message_stop"})
        self.wfile.write(b"0\r\n\r\n")
        self.wfile.flush()


    def send_json(self, status, data):
        body = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def data(self, data):
        text = data if isinstance(data, str) else json.dumps(data)
        chunk = f"data: {text}\n\n".encode()
        self.wfile.write(f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n")
        self.wfile.flush()

    def chat_completions(self, body):
        def error(status, message):
            return self.send_json(status, {"error": {"message": message, "code": status}})
        if not body.get("stream"):
            return error(400, "stand-in only streams")
        question = body["messages"][-1]["content"]
        if not self.headers.get("authorization"):
            return error(401, "stand-in got no credential header")
        if "fail-auth" in question:
            return error(401, "Incorrect API key provided")
        if "fail-credit" in question:
            return error(402, "Insufficient credits. Add more using https://example.invalid/credits")
        if "fail-busy" in question:
            return error(503, "The server is overloaded")
        if "fail-model" in question:
            return error(404, f"The model {body.get('model')} does not exist")

        if "long" in question:
            words = " ".join(f"Sentence {n} of a long stand-in answer." for n in range(1, 41)).split(" ")
        elif "refuse" in question or "fail-stream" in question:
            words = "I started".split(" ")
        else:
            words = f"Stand-in answer to: {question}".split(" ")
        delay = 0.3 if "slow" in question else 0.02

        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        self.wfile.write(b"7\r\n: ping\n\r\n")
        for i, word in enumerate(words):
            time.sleep(delay)
            self.data({"id": "chatcmpl-stand-in", "object": "chat.completion.chunk", "model": body.get("model"),
                       "choices": [{"index": 0, "delta": {"content": word if i == 0 else " " + word},
                                    "finish_reason": None}]})
        if "fail-stream" in question:
            self.data({"error": {"message": "The provider stopped mid-answer", "code": 502}})
        else:
            finish = "content_filter" if "refuse" in question else "stop"
            self.data({"id": "chatcmpl-stand-in", "object": "chat.completion.chunk",
                       "choices": [{"index": 0, "delta": {}, "finish_reason": finish}]})
            self.data("[DONE]")
        self.wfile.write(b"0\r\n\r\n")
        self.wfile.flush()


if __name__ == "__main__":
    port, REQUEST_LOG = int(sys.argv[1]), sys.argv[2]
    print(f"stand-in listening on 127.0.0.1:{port}", flush=True)
    ThreadingHTTPServer(("127.0.0.1", port), StandIn).serve_forever()
