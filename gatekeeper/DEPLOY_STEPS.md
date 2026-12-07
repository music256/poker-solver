# Deploy บักแดง MCP Gatekeeper
## 1. เชื่อม Cloudflare Workers Free กับ GitHub
1. บัญชีนี้มี KV `bak-daeng-solver-kv` แล้ว ถ้าลงในบัญชีอื่น ไปที่ **Cloudflare Dashboard → Workers KV → Create instance** แล้วนำ Namespace ID ไปแทนค่าของ binding `SOLVER_KV` ใน `gatekeeper/wrangler.jsonc` ไม่ต้องสร้าง `OAUTH_LEDGER` เอง: deploy ครั้งแรกจะสร้าง SQLite Durable Object ให้
2. ใน **Workers & Pages → bak-daeng-mcp-gatekeeper → Settings → Builds → Connect** (ถ้ายังไม่มี Worker ใช้ **Create application → GitHub**) อนุญาต GitHub เฉพาะ `music256/poker-solver` แล้วตั้ง Production branch **`bakdaeng-kaggle-phase2`**, Root directory **`gatekeeper`**, Build command **`npm ci`**, Deploy command **`npx wrangler deploy`** ปิด non-production branch builds และใช้ `*.workers.dev` ไม่ต้องซื้อโดเมน ใช้ Workers Free ได้ภายในโควตา

## 2. ตั้ง Secrets
ที่ **Worker → Settings → Variables and Secrets → Add** เลือกชนิด **Secret** ไม่ใช่ Build secret:

| ชื่อ | ค่า |
|---|---|
| `OAUTH_CLIENT_ID` | ชื่อที่ตั้งเอง เช่น `bak-daeng-gemini` |
| `OAUTH_CLIENT_SECRET` | ค่าสุ่มยาว เช่น จาก `openssl rand -hex 32` |
| `OWNER_PASSCODE` | ค่าสุ่มคนละชุด เก็บไว้กรอกเฉพาะหน้าอนุญาตของ Worker |
| `INTERNAL_BRIDGE_SECRET` | ค่าสุ่มอย่างน้อย 32 อักขระ ต้องตรงกับ Kaggle Secrets |

`PUBLIC_ORIGIN` ตั้งใน Wrangler แล้ว ถ้าลงบัญชีอื่นให้แก้เป็น URL Worker จริง (ไม่ต่อ path) เพิ่ม **Text** ชื่อ `GEMINI_REDIRECT_URI` หลังทราบ callback เต็มในขั้นตอนถัดไป ห้ามใส่ secret ใน GitHub, Notebook หรือ Dataset

## 3. รัน Kaggle แล้วเชื่อม Gemini Web
1. ใช้ [Run Notebook เฟส 2](../kaggle/bakdaeng_run.ipynb) กับ Private Dataset เดิม ไม่ต้อง build ใหม่ ตั้ง Kaggle Secrets: `WORKER_REGISTER_URL` = **`https://bak-daeng-mcp-gatekeeper.tanupong-5444.workers.dev/internal/register`** และ `INTERNAL_BRIDGE_SECRET` = ค่าเดียวกับ Worker จากนั้นรันแบบ Interactive รอ **Bak-Daeng Ready** (KV อาจใช้เวลาประมาณหนึ่งนาทีในการกระจาย URL ใหม่)
2. ใน **Gemini Web → Settings → Connected Apps → Add a custom app → Show more** ใส่ MCP Server URL = **`https://bak-daeng-mcp-gatekeeper.tanupong-5444.workers.dev/mcp`** และ Client ID / Client Secret จากข้อ 2 อย่าใส่ passcode หรือ bridge secret ลง Gemini
3. ครั้งแรกที่ยังไม่มี callback ให้เริ่มเชื่อมเพื่อดู request ไปหน้า `/oauth/authorize` จาก address bar หรือ Network ใน DevTools คัดเฉพาะค่าของ `redirect_uri` ที่ถอด URL encoding แล้ว ตั้งเป็น **Text** `GEMINI_REDIRECT_URI` แบบตรงเต็มทั้งโดเมนและ path ของ Google (ไม่ใช้ wildcard) บันทึก แล้วเริ่มเชื่อมใหม่ กรอก `OWNER_PASSCODE` เฉพาะหน้า Worker ของคุณ
4. ลองเรียก `list_ranges` ก่อนสั่ง Solve เปิด `/mcp` ตรง ๆ แบบไม่ส่ง token ต้องได้ 401 ถ้าขึ้น offline ให้เปิด Kaggle Runner ใหม่ ไม่ต้องเปลี่ยน URL ใน Gemini

URL ของ Worker เปิดให้ค้นพบได้ แต่ข้อมูลอยู่หลัง OAuth สำหรับเจ้าของเท่านั้น ไม่มีชาร์ตใน GitHub หรือ KV ส่วน Gemini, Cloudflare และ Kaggle ยังประมวลผลข้อมูลที่คุณส่งผ่าน MCP

อ้างอิง: [Workers Builds](https://developers.cloudflare.com/workers/ci-cd/builds/configuration/) · [Workers KV](https://developers.cloudflare.com/kv/get-started/) · [Worker Secrets](https://developers.cloudflare.com/workers/configuration/secrets/) · [Gemini Custom Apps](https://support.google.com/gemini/answer/17209137) · [Google OAuth](https://developers.google.com/connected-apps/mcp/oauth)
