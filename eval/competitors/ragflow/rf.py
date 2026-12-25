"""RAGFlow client for the comparison: login, API token, helpers."""
import base64, json, os, requests
from Cryptodome.PublicKey import RSA
from Cryptodome.Cipher import PKCS1_v1_5
BASE = "http://127.0.0.1:9380"
PUB = open(os.environ.get("RAGFLOW_PUBLIC_PEM", os.path.join(os.path.dirname(__file__), "ragflow/conf/public.pem"))).read()
EMAIL, PASSWORD = "uke-compare@example.com", "uke-compare-local"
def enc(p):
    return base64.b64encode(PKCS1_v1_5.new(RSA.import_key(PUB)).encrypt(base64.b64encode(p.encode()))).decode()
def login():
    s = requests.Session()
    r = s.post(f"{BASE}/api/v1/users", json={"email": EMAIL, "nickname": "uke", "password": enc(PASSWORD)}).json()
    r = s.post(f"{BASE}/api/v1/auth/login", json={"email": EMAIL, "password": enc(PASSWORD)})
    assert r.json().get("code") == 0, r.text[:300]
    s.headers["Authorization"] = r.headers["Authorization"]
    return s
if __name__ == "__main__":
    s = login(); print("logged in")
    print(json.dumps(s.get(f"{BASE}/api/v1/providers").json())[:500])
