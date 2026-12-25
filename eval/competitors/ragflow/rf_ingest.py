"""Create the RAGFlow dataset with default settings and upload the whole corpus, then start parsing."""
import json, os, sys, time
from rf import login, BASE
A = r"C:\Users\Dell\Documents\website2md\archive"
s = login()
EMB = "bge-m3-FP16.gguf@embed@OpenAI-API-Compatible"
state_path = "rf_state.json"
state = json.load(open(state_path)) if os.path.exists(state_path) else {}
if "dataset" not in state:
    r = s.post(f"{BASE}/api/v1/datasets", json={"name": "ezidi-archive", "embedding_model": EMB, "parse_type": 1, "parser_id": "naive"}).json()
    print(r); state["dataset"] = r["data"]["id"]; json.dump(state, open(state_path, "w"))
ds = state["dataset"]
done = set(state.get("uploaded", []))
files = sorted(f for f in os.listdir(A) if f.endswith(".md") and f not in done)
print(len(files), "to upload", flush=True)
B = 40
for i in range(0, len(files), B):
    batch = files[i:i + B]
    handles = [("file", (f, open(os.path.join(A, f), "rb"), "text/markdown")) for f in batch]
    for attempt in range(5):
        try:
            r = s.post(f"{BASE}/api/v1/datasets/{ds}/documents", files=handles, timeout=600).json()
            break
        except Exception as e:
            print("retry", e, flush=True); time.sleep(10)
    for _, h in handles: h[1].close()
    if r.get("code") != 0:
        print("upload failed", r.get("message"), flush=True); sys.exit(1)
    ids = [d["id"] for d in r["data"]]
    p = s.post(f"{BASE}/api/v1/datasets/{ds}/chunks", json={"document_ids": ids}).json()
    if p.get("code") != 0:
        print("parse failed", p, flush=True); sys.exit(1)
    done.update(batch); state["uploaded"] = sorted(done); json.dump(state, open(state_path, "w"))
    if i % 2000 == 0: print(len(done), "uploaded", flush=True)
print("all uploaded and queued", flush=True)
