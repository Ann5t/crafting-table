import socket, json, sys
s = socket.create_connection(("127.0.0.1", 54724), 3)
hello = {"v":1,"type":"node.hello","id":"x","seq":0,"ts":1.0,"corr_id":"",
         "payload":{"node_id":"T1","caps":{"os":"linux","arch":"x86_64","tags":[],"software":{},"cpu":4},"agent":"t"}}
s.sendall((json.dumps(hello)+"\n").encode())
s.settimeout(3)
try:
    print("reply:", s.recv(4096)[:200])
except Exception as e:
    print("no reply:", e)
