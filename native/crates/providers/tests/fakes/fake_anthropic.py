"""A fake Anthropic Messages API for Claude Code: `fake_anthropic.py <port> <log>`.

Every request is logged (method, path, then the body, one line). A POST to
`/v1/messages` is answered with the reply "Done", streamed as server-sent
events when the request asks for a stream, else as one message; a token
count is answered with one token; anything else with `{}`.
"""
import http.server
import json
import sys

PORT = int(sys.argv[1])
LOG = sys.argv[2]
count = [0]


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *args):
        pass

    def send(self, status, kind, body):
        self.send_response(status)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        with open(LOG, 'a') as f:
            f.write('GET %s\n' % self.path)
        self.send(200, 'application/json', b'{}')

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', '0'))).decode('utf-8', 'replace')
        with open(LOG, 'a') as f:
            f.write('POST %s %s\n' % (self.path, body.replace('\n', ' ')))
        path = self.path.split('?')[0]
        if path.endswith('/count_tokens'):
            return self.send(200, 'application/json', b'{"input_tokens":1}')
        if not path.endswith('/v1/messages'):
            return self.send(200, 'application/json', b'{}')
        request = json.loads(body)
        count[0] += 1
        message = {'id': 'msg_%d' % count[0], 'type': 'message', 'role': 'assistant',
                   'model': request.get('model', 'fake'), 'content': [], 'stop_reason': None,
                   'stop_sequence': None, 'usage': {'input_tokens': 1, 'output_tokens': 1}}
        if not request.get('stream'):
            done = dict(message, content=[{'type': 'text', 'text': 'Done'}], stop_reason='end_turn')
            return self.send(200, 'application/json', json.dumps(done).encode())
        events = [
            ('message_start', {'message': message}),
            ('content_block_start', {'index': 0, 'content_block': {'type': 'text', 'text': ''}}),
            ('content_block_delta', {'index': 0, 'delta': {'type': 'text_delta', 'text': 'Done'}}),
            ('content_block_stop', {'index': 0}),
            ('message_delta', {'delta': {'stop_reason': 'end_turn', 'stop_sequence': None}, 'usage': {'output_tokens': 1}}),
            ('message_stop', {}),
        ]
        payload = b''.join(
            ('event: %s\ndata: %s\n\n' % (name, json.dumps(dict(data, type=name)))).encode()
            for name, data in events)
        self.send(200, 'text/event-stream', payload)


http.server.ThreadingHTTPServer(('127.0.0.1', PORT), Handler).serve_forever()
