"""Black-box contract tests. Only a synthetic local HTTP listener; never contacts Magpie."""
import argparse
import contextlib
import hashlib
import http.server
import json
import subprocess
import threading
import unittest
import zipfile
from pathlib import Path

PACKAGE = None
VERSION = None
VENDOR = {"object":"list","has_more":False,"data":[
    {"id":"demo/seeing","tool_call":True,"modalities":{"input":["text","image"]},"context_window":48000,"max_output_tokens":4096},
    {"id":"demo/quiet","tool_call":False,"modalities":{"input":["text"]}},
]}
PROVIDER = {"package":"wecode.magpie","artifact":"sample-hash","service":"model.provider.wecode.magpie","api_major":1,"process_generation":"one"}
ADDRESS = {"provider":PROVIDER,"call":{"task":{"instance":"test","task":"test-catalog"},"epoch":0,"invocation":"first"}}
HELLO = (200,{"name":"magpie","version":"fixture"}, {})


def frame(message):
    return (json.dumps({"version":1,"message":message},ensure_ascii=False)+"\n").encode()


def call(base=None, ids=None, address=ADDRESS, protocol="openai-chat"):
    args = {"provider_id":"alias","connection":{"base_url":base or "https://example.invalid/v1","protocol":protocol}}
    if ids is not None:
        args["discovered_models"]=ids
    return {"kind":"call","request":{"address":address,"method":"catalog","arguments":args}}


def once(*messages):
    proc = subprocess.run([PACKAGE / json.loads((PACKAGE/"plugin.json").read_bytes())["entry"]], input=b"".join(frame(m) for m in messages),capture_output=True,timeout=8)
    return proc.returncode, [json.loads(line)["message"] for line in proc.stdout.splitlines()], proc.stderr


@contextlib.contextmanager
def gateway(catalogue=(200,VENDOR,{}), hello=HELLO, on_models=None):
    seen=[]
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append((self.path,self.headers.get("Authorization")))
            if self.path=="/api/hello":
                status,body,headers=hello
            elif self.path=="/v1/models":
                if on_models: on_models()
                status,body,headers=catalogue
            else: status,body,headers=404,{},{}
            self.send_response(status)
            b=body if isinstance(body,bytes) else json.dumps(body).encode()
            for k,v in headers.items(): self.send_header(k,v)
            self.send_header("Content-Length",str(len(b))); self.end_headers()
            try: self.wfile.write(b)
            except (BrokenPipeError,ConnectionResetError): pass
        def log_message(self,*_): pass
    server=http.server.ThreadingHTTPServer(("127.0.0.1",0),Handler)
    thread=threading.Thread(target=server.serve_forever,kwargs={"poll_interval":.01},daemon=True);thread.start()
    try: yield f"http://127.0.0.1:{server.server_port}/v1",seen
    finally:
        server.shutdown();server.server_close();thread.join()


class Package(unittest.TestCase):
    def outcome(self,request):
        code,msg,stderr=once(request)
        self.assertEqual((code,stderr),(0,b""))
        self.assertEqual(len(msg),1)
        self.assertEqual((msg[0]["kind"],msg[0]["address"]),("result",request["request"]["address"]))
        return msg[0]["outcome"]

    def value(self,request):
        out=self.outcome(request)
        self.assertEqual(out["status"],"succeeded")
        return out["value"]

    def test_manifest_archive_and_digest(self):
        manifest=json.loads((PACKAGE/"plugin.json").read_bytes())
        self.assertEqual(manifest["provides"],[{"name":"model.provider.wecode.magpie","api_major":1}])
        self.assertEqual(manifest["requires"],[])
        root=PACKAGE.parent
        sha,name=(root/"SHA256SUMS").read_text().strip().split()
        archive=root/name
        self.assertEqual(hashlib.sha256(archive.read_bytes()).hexdigest(),sha)
        with zipfile.ZipFile(archive) as z:
            self.assertEqual(set(z.namelist()), {"plugin.json", manifest["entry"], "THIRD-PARTY-NOTICES.txt", "provider-discovery.json"})
            for path in z.namelist():self.assertEqual(z.read(path),(PACKAGE/path).read_bytes())
            self.assertTrue(z.getinfo(manifest["entry"]).external_attr >> 16 & 0o111)
            notices=z.read("THIRD-PARTY-NOTICES.txt").decode()
            self.assertIn("reqwest ",notices)
            self.assertIn("serde_json ",notices)
            self.assertNotIn(str(Path.home()),notices)

    def test_local_discovery_is_only_the_documented_literal_loopback_candidate(self):
        # The host owns the probe. The package contributes a bounded endpoint
        # and identity assertion, not a script, URL supplied by a task, or a key.
        self.assertEqual(json.loads((PACKAGE / "provider-discovery.json").read_bytes()), {
            "format": 1,
            "candidates": [{
                "id": "local-default",
                "base_url": "http://127.0.0.1:3425/v1",
                "protocol": "openai-chat",
                "authentication": "none",
                "probe": {"path": "/api/hello", "response_field": "name", "equals": "magpie"},
            }],
        })

    def test_native_catalog_and_handshake(self):
        init={"kind":"initialize","provider":PROVIDER,"package_version":VERSION}
        with gateway() as (url,seen):
            code,msg,stderr=once(init,call(url))
            self.assertEqual((code,stderr),(0,b""))
            self.assertEqual(msg[0],{**init,"kind":"ready"})
            self.assertEqual(msg[1]["address"],ADDRESS)
            val=msg[1]["outcome"]["value"]
            self.assertEqual(val["status"],"ready")
            self.assertEqual(val["models"][0],{"id":"demo/seeing","context_window":48000,"max_output_tokens":4096,"stream":None,"image_input":True,"tools":True})
            self.assertEqual(val["models"][1],{"id":"demo/quiet","context_window":None,"max_output_tokens":None,"stream":None,"image_input":False,"tools":False})
            self.assertEqual(seen,[("/api/hello",None),("/v1/models",None)])
            self.assertEqual(self.value(call(url,ids=[])),{"status":"ready","models":[]})

    def test_empty_scoped_and_conflicting(self):
        with gateway((200,{"object":"list","has_more":False,"data":[]},{})) as (url,_):
            self.assertEqual(self.value(call(url)),{"status":"ready","models":[]})
        with gateway() as (url,_):
            self.assertEqual([m["id"] for m in self.value(call(url,ids=["demo/quiet"]))["models"]],["demo/quiet"])
            self.assertEqual(self.value(call(url,ids=["demo/missing"])),{"status":"unavailable"})

    def test_nonlocal_is_host_only_and_keeps_unknowns(self):
        # example.invalid is guaranteed not to resolve. An ID list cannot imply any capability.
        self.assertEqual(self.value(call(ids=["demo/unique"])),{"status":"ready","models":[{"id":"demo/unique","context_window":None,"max_output_tokens":None,"stream":None,"image_input":None,"tools":None}]})
        self.assertEqual(self.value(call(ids=[])),{"status":"ready","models":[]})
        self.assertEqual(self.value(call()),{"status":"unavailable"})
        self.assertEqual(self.value(call(ids=["demo"],protocol="openai-responses")),{"status":"unavailable"})
        self.assertEqual(self.outcome(call(ids=["a","a"]))["code"],"invalid_argument")
        self.assertEqual(self.outcome(call(ids=["a"]*129))["code"],"invalid_argument")

    def test_denies_address_changes_and_secrets(self):
        for base in ("http://example.invalid/v1","http://localhost/v1","http://127.1/v1","http://2130706433/v1","http://127.0.0.1/other/../v1","http://127.0.0.1/v1?secret=X","https://user:synthetic@example.invalid/","http://127.0.0.1@127.0.0.1/"):
            with self.subTest(base=base):self.assertEqual(self.outcome(call(base))["code"],"invalid_argument")
        request=call()
        request["request"]["arguments"]["connection"]["credential"]="fixture-value-must-not-appear"
        code,msg,err=once(request)
        self.assertEqual(code,0);self.assertNotIn("fixture-value-must-not-appear",str(msg)+str(err))
        self.assertEqual(msg[0]["outcome"]["code"],"invalid_argument")
        with gateway() as (dest,hits), gateway((302,b"",{"Location":dest})) as (origin,_):
            self.assertEqual(self.value(call(origin)),{"status":"unavailable"})
            self.assertEqual(hits,[])
        with gateway(hello=(200,{"name":"unknown"},{})) as (url,seen):
            self.assertEqual(self.value(call(url)),{"status":"unavailable"})
            self.assertEqual(seen,[("/api/hello",None)])

    def test_incomplete_malformed_and_duplicates_are_not_empty_success(self):
        bads=[
            ({},{}),({"object":"list","data":[{"id":"duplicate"},{"id":"duplicate"}]},{}),
            ({"object":"list","data":[{"id":"a"},{"id":"b","context_window":3}]},{}),
            ({"object":"list","data":[{"id":"a","context_window":1024,"max_output_tokens":1024}]},{}),
            ({"object":"list","data":[{"id":str(n)} for n in range(129)]},{}),
            ({**VENDOR,"has_more":True},{}),({**VENDOR,"next_cursor":"page2"},{}),
            (VENDOR,{"Link":'<https://example.invalid/>; rel="next"'}),(VENDOR,{"Content-Range":"items 0-1/20"}),
            (VENDOR,{"X-Next-Page":"2"}),(b"x"*1048577,{}),
        ]
        for i,(body,headers) in enumerate(bads):
            with self.subTest(i=i), gateway((200,body,headers)) as (url,_):
                self.assertEqual(self.value(call(url)),{"status":"unavailable"})

    def test_auth_is_not_a_transport_error(self):
        for status,expected in [(401,"authorization_required"),(403,"authorization_required"),(429,"unavailable"),(502,"unavailable"),(206,"unavailable")]:
            with self.subTest(status=status),gateway((status,b"synthetic-marker",{})) as (url,_):
                self.assertEqual(self.value(call(url)),{"status":expected})

    def test_cancellation_preserves_identity_and_allows_followup(self):
        entered,finish=threading.Event(),threading.Event()
        def hold():entered.set();finish.wait(4)
        binary=PACKAGE/json.loads((PACKAGE/"plugin.json").read_bytes())["entry"]
        with gateway(on_models=hold) as (url,_),subprocess.Popen([binary],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE) as p:
            try:
                p.stdin.write(frame(call(url)));p.stdin.flush()
                self.assertTrue(entered.wait(3),"no catalog request")
                other={**ADDRESS,"call":{**ADDRESS["call"],"invocation":"other"}}
                out,err=p.communicate(frame({"kind":"cancel","address":other})+frame({"kind":"cancel","address":ADDRESS})+frame(call(ids=[],address=other)),timeout=3)
                records=[json.loads(l)["message"] for l in out.splitlines()]
                self.assertEqual([r["address"] for r in records],[ADDRESS,other])
                self.assertEqual([r["outcome"]["status"] for r in records],["cancelled","succeeded"])
                self.assertEqual((err,p.returncode),(b"",0))
            finally:finish.set()

    def test_invalid_wire_does_not_route(self):
        with gateway() as (url,seen):
            impostor={**ADDRESS,"provider":{**PROVIDER,"package":"other.package"}}
            code,msg,_=once(call(url,address=impostor)); self.assertNotEqual(code,0); self.assertEqual(msg,[]); self.assertEqual(seen,[])
            for patch in [{"package_version":"wrong"},{"provider":{**PROVIDER,"service":"model.complete"}}]:
                code,msg,_=once({"kind":"initialize","provider":PROVIDER,"package_version":VERSION,**patch});self.assertNotEqual(code,0);self.assertEqual(msg,[])
            bad=call(url);bad["request"]["method"]="model.complete"
            self.assertEqual(self.outcome(bad)["code"],"unsupported_method")
            self.assertEqual(seen,[])


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__);p.add_argument("--package",required=True,type=Path);args,rest=p.parse_known_args()
    PACKAGE=args.package.resolve()
    VERSION=json.loads((PACKAGE/"plugin.json").read_bytes())["version"]
    unittest.main(argv=["test_package",*rest])
