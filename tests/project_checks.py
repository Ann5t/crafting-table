"""Model fixture and public-API checks for the project library."""
import base64
import io
import json
from uuid import uuid4
from zipfile import ZipFile


READ = "查阅项目指标"
NOTE = "把项目指标整理成笔记"
REMOVE = "重命名并移除指标"


def model_turn(payload):
    messages = payload["messages"]
    start = max(n for n,m in enumerate(messages) if m["role"] == "user")
    prompt = messages[start]["content"]
    if prompt not in (READ,NOTE,REMOVE):
        return None
    results = [json.loads(m["content"]) for m in messages[start+1:] if m["role"]=="tool"]
    def invoke(tool_name, **args):
        return {"role":"assistant","content":None,"tool_calls":[{"id":str(uuid4()),"type":"function",
                "function":{"name":tool_name,"arguments":json.dumps(args,ensure_ascii=False)}}]}
    def reply(value):
        return {"role":"assistant","content":value}
    if not results:
        return invoke("find_materials",query="指标")
    if "error" in results[-1]:
        return reply(results[-1]["error"])
    files = results[0].get("files",[])
    if not files:
        return reply("项目中没有匹配的指标。")
    item = files[0]
    if len(results)==1:
        if prompt==REMOVE:
            return invoke("rename_material",id=item["id"],name="已整理.md",revision=item["revision"])
        return invoke("read_material",id=item["id"])
    if len(results)==2 and prompt==REMOVE:
        return invoke("remove_material",id=item["id"],revision=results[-1]["revision"])
    if len(results)==2 and prompt==NOTE:
        return invoke("save_note",name="核对笔记.md",text="摘录自"+item["name"]+"："+results[-1]["text"])
    return reply({"read":results[1].get("text",""),"write":"已写入核对笔记。","remove":"已将资料移到回收站。"}[
                 "write" if prompt==NOTE else "remove" if prompt==REMOVE else "read"])


def exercise(call_owner, node_post, rejected, post, job, completed, probe, foreign, fixture):
    def project(name):
        return call_owner("/api/projects",{"id":str(uuid4()),"name":name})["id"]
    a,b=project("资料核对"),project("隔离项目")
    def materials(p):
        return "/api/projects/"+p+"/materials"
    def upload(p,name,data):
        ident=str(uuid4())
        body={"action":"upload","id":ident,"name":name,"data":base64.b64encode(data).decode()}
        assert call_owner(materials(p),body)["id"]==call_owner(materials(p),body)["id"]==ident
        return ident
    original="目标焦距 85 mm。".encode()
    shared=upload(a,"指标.md",original)
    hidden=upload(b,"其他记录.md","隔离文件".encode())
    pdf=upload(a,"参考.pdf",fixture.read_bytes())
    doc=io.BytesIO()
    with ZipFile(doc,"w") as z:
        z.writestr("word/document.xml",'<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>验收样本</w:t></w:r></w:p></w:body></w:document>'.encode())
    word=upload(a,"样本.docx",doc.getvalue())
    binary=upload(a,"测量.bin",bytes(range(256)))
    assert call_owner(materials(a)+"/"+shared,binary=True)==original
    rejected(404,lambda:call_owner(materials(b)+"/"+shared,binary=True))
    first=completed(post(job("chat",READ,project=a)))
    assert first["message"]==original.decode() and first["sources"][0]["id"]==shared
    second=completed(post(job("chat",NOTE,"test-node",project=a,manage_files=True)))
    assert second["message"]=="已写入核对笔记。" and second["target"]=="test-node"
    files=call_owner("/api/state")["materials"]
    note=next(f for f in files if f["name"]=="核对笔记.md" and f["project"]==a)
    assert note["actor"]=="AI" and original in call_owner(materials(a)+"/"+note["id"],binary=True)
    assert next(f for f in files if f["id"]==pdf)["text_length"]>0
    assert next(f for f in files if f["id"]==word)["text_length"]==4
    assert next(f for f in files if f["id"]==binary)["text_length"]==0
    assert call_owner(materials(a)+"/"+binary,binary=True)==bytes(range(256))
    trashed=call_owner(materials(a),{"action":"trash","id":binary,"revision":1})
    call_owner(materials(a),{"action":"purge","id":binary,"revision":trashed["revision"]})
    assert all(f["id"]!=binary for f in call_owner("/api/state")["materials"])
    rejected(404,lambda:call_owner(materials(a)+"/"+binary,binary=True))
    assert completed(post(job("chat",READ,project=b)))["message"]=="项目中没有匹配的指标。"
    rejected(409,lambda:post(job("chat","移动对话",project=b,conversation=first["conversation"])))
    # Remove the generated note so the fixture's next search has one matching original.
    call_owner(materials(a),{"id":note["id"],"revision":1,"action":"trash"})
    removed=completed(post(job("chat",REMOVE,project=a,manage_files=True)))
    assert removed["message"]=="已将资料移到回收站。"
    item=next(x for x in call_owner("/api/state")["materials"] if x["id"]==shared)
    assert (item["name"],item["status"],item["actor"])==("已整理.md","trash","AI")
    assert completed(post(job("chat",READ,project=a)))["message"]=="项目中没有匹配的指标。"
    rejected(409,lambda:call_owner(materials(a),{"action":"restore","id":shared,"revision":1}))
    call_owner(materials(a),{"action":"restore","id":shared,"revision":item["revision"]})
    assert call_owner(materials(a)+"/"+shared,binary=True)==original

    ident=post(job("chat","权限核对","probe",project=a))
    claim=node_post("claim",probe,{"caps":["minimax"]})
    base={"id":ident,"lease":claim["lease"],"call_id":"local-check"}
    packet={**base,"tool":"read_material","arguments":{"id":hidden}}
    rejected(404,lambda:node_post("material",probe,packet))
    rejected(403,lambda:node_post("material",foreign,{**packet,"arguments":{"id":shared}}))
    write={**base,"tool":"save_note","arguments":{"name":"操作回执","text":"只写入一次"}}
    assert node_post("material",probe,write)==node_post("material",probe,write)
    assert sum(m["name"]=="操作回执.md" for m in call_owner("/api/state")["materials"])==1
    rejected(403,lambda:node_post("material",probe,{**base,"tool":"purge","arguments":{"id":shared,"revision":4}}))
    # A setting changed on a different client also applies to already-running jobs.
    call_owner("/api/projects/"+a+"/access",{"ai_write":False})
    rejected(403,lambda:node_post("material",probe,{**base,"tool":"save_note","arguments":{"name":"x","text":"x"}}))
    assert next(p for p in call_owner("/api/state")["projects"] if p["id"]==a)["ai_write"]==0
    node_post("finish",probe,{"id":ident,"lease":claim["lease"],"message":"完成"})
    rejected(403,lambda:node_post("material",probe,{**packet,"arguments":{"id":shared}}))
    print("通过：两段项目对话共用原件、设备端读取与写回、来源记录、AI 改名移除、恢复、版本冲突及跨项目隔离。",flush=True)
