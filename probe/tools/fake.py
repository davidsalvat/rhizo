import http.server,json
class H(http.server.BaseHTTPRequestHandler):
    protocol_version="HTTP/1.1"
    def log_message(s,*a): pass
    def do_POST(s):
        b=json.loads(s.rfile.read(int(s.headers['content-length'])))
        last=b['messages'][-1]
        if last['role']=='tool': m={"role":"assistant","content":"GOT "+last['content']}
        elif last['content'].startswith('js: '): m={"role":"assistant","content":None,"tool_calls":[{"id":"c1","type":"function","function":{"name":"run_js","arguments":json.dumps({"code":last['content'][4:]})}}]}
        elif last['content'].startswith('py: '): m={"role":"assistant","content":None,"tool_calls":[{"id":"c1","type":"function","function":{"name":"run_python","arguments":json.dumps({"code":last['content'][4:]})}}]}
        else: m={"role":"assistant","content":"tools: "+",".join(t['function']['name'] for t in b.get('tools',[]))}
        r=json.dumps({"object":"chat.completion","model":"f","choices":[{"index":0,"message":m,"finish_reason":"stop"}]}).encode()
        s.send_response(200); s.send_header('content-type','application/json'); s.send_header('content-length',str(len(r))); s.end_headers(); s.wfile.write(r)
http.server.ThreadingHTTPServer(('127.0.0.1',18434),H).serve_forever()
