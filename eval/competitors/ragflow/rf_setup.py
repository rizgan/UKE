import json
from rf import login, BASE
s = login()
P = "OpenAI-API-Compatible"
print(s.put(f"{BASE}/api/v1/providers", json={"provider_name": P}).json())
for inst, url, model, typ, mt in [("embed", "http://host.docker.internal:8888/v1", "bge-m3-FP16.gguf", "embedding", 8192),
                                  ("rerank", "http://host.docker.internal:8889/v1", "bge-reranker-v2-m3-FP16.gguf", "rerank", 8192)]:
    print(s.post(f"{BASE}/api/v1/providers/{P}/instances", json={"instance_name": inst, "api_key": json.dumps("local"), "base_url": url}).json())
    print(s.post(f"{BASE}/api/v1/providers/{P}/instances/{inst}/models", json={"model_name": model, "model_type": [typ], "max_tokens": mt}).json())
print(s.get(f"{BASE}/api/v1/providers/{P}/instances/embed/connection").json())
r = s.post(f"{BASE}/api/v1/command/embeddings", json={"model_provider": P, "model_instance": "embed", "model_name": "bge-m3-FP16.gguf", "texts": ["test"]})
print(r.text[:300])
