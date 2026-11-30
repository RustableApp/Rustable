#!/usr/bin/env python3
"""Loopback-only disposable CQL v4 protocol trace; optional response delay.

Never use with a user's database: logs contain fixture queries. Delay is scheduled
per frame without serial sleeps in the reader, preserving pipelined responses.
"""
import argparse, json, queue, socket, struct, threading, time
p=argparse.ArgumentParser();p.add_argument('--listen',type=int,default=43942);p.add_argument('--upstream',type=int,default=43943);p.add_argument('--delay-ms',type=float,default=0);p.add_argument('--log',required=True)
a=p.parse_args();lock=threading.Lock();prepared={};serial=0
log=open(a.log,'w',buffering=1)
def emit(**record):
 with lock: log.write(json.dumps({'time':time.monotonic(),**record})+'\n')
def exact(s,n):
 data=bytearray()
 while len(data)<n:
  part=s.recv(n-len(data))
  if not part: raise EOFError()
  data.extend(part)
 return bytes(data)
def frame(s):
 h=exact(s,9);version,flags,stream,opcode,length=struct.unpack('>BBhBI',h)
 if version&0x7f != 4 or flags&1 or length>64*1024*1024: raise ValueError('Expected uncompressed CQLv4 fixture frame')
 return h+exact(s,length),stream,opcode

def serve(client,connection):
 server=socket.create_connection(('127.0.0.1',a.upstream));pending={};responses=queue.Queue(16);stopped=threading.Event()
 def stop():
  stopped.set()
  for s in [client,server]:
   try:s.shutdown(socket.SHUT_RDWR)
   except OSError:pass
   s.close()
 def requests():
  try:
   while not stopped.is_set():
    data,stream,opcode=frame(client);body=data[9:];query=None
    if opcode in [7,9] and len(body)>=4:
     size=struct.unpack('>I',body[:4])[0];query=body[4:4+size].decode('utf8','replace')
    elif opcode==10 and len(body)>=2:
     size=struct.unpack('>H',body[:2])[0];query=prepared.get(body[2:2+size].hex())
    pending[stream]=(opcode,query)
    emit(direction='request',connection=connection,stream=stream,opcode=opcode,query=query)
    server.sendall(data)
  except (EOFError,OSError,ValueError) as e:
   if not stopped.is_set():emit(connection=connection,end=type(e).__name__)
  finally:stop()
 def read_responses():
  try:
   while not stopped.is_set():
    data,stream,opcode=frame(server);body=data[9:];request,query=pending.pop(stream,(None,None))
    if opcode==8 and len(body)>=6 and struct.unpack('>I',body[:4])[0]==4:
     size=struct.unpack('>H',body[4:6])[0];prepared[body[6:6+size].hex()]=query
    emit(direction='response-ready',connection=connection,stream=stream,opcode=opcode,query=query)
    responses.put((time.monotonic()+a.delay_ms/1000,data,stream,opcode,query),timeout=30)
  except (EOFError,OSError,ValueError,queue.Full) as e:
   if not stopped.is_set():emit(connection=connection,end=type(e).__name__)
  finally:stop()
 def send_responses():
  try:
   while not stopped.is_set():
    try:due,data,stream,opcode,query=responses.get(timeout=1)
    except queue.Empty:continue
    if stopped.wait(max(0,due-time.monotonic())):return
    client.sendall(data)
    emit(direction='response',connection=connection,stream=stream,opcode=opcode,query=query)
  except OSError:stop()
 for worker in [requests,read_responses,send_responses]:threading.Thread(target=worker,daemon=True).start()
with socket.create_server(('127.0.0.1',a.listen)) as listener:
 print(f'CQL trace proxy 127.0.0.1:{a.listen} → 127.0.0.1:{a.upstream}; delay {a.delay_ms}ms',flush=True)
 while True:
  client,_=listener.accept();serial+=1;serve(client,serial)
