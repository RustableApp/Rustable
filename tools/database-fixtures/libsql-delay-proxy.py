import http.server,http.client,time,json
class Proxy(http.server.BaseHTTPRequestHandler):
 def do_POST(self):
  size=int(self.headers['Content-Length']); assert size<1048576
  body=self.rfile.read(size)
  time.sleep(.015)
  c=http.client.HTTPConnection('127.0.0.1',48081,timeout=5)
  c.request('POST',self.path,body,{'Content-Type':'application/json'})
  r=c.getresponse(); data=r.read(); status=r.status; c.close()
  time.sleep(.015)
  self.send_response(status);self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
  print(json.dumps({'requests':[x['type'] for x in json.loads(body)['requests']],'status':status}),flush=True)
 def log_message(self,*args):pass
http.server.HTTPServer(('127.0.0.1',48082),Proxy).serve_forever()
