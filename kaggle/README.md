# บักแดง: Personal Solver Heavy Edition บน Kaggle

ใช้กับ **Kaggle Linux x86_64 CPU session ที่มี AVX2 / x86-64-v3** ไม่ใช้ GPU ไม่เปลี่ยน Windows Sandy Bridge build เดิม
30 GB คือคลาสเครื่องเป้าหมาย ไม่ใช่ RAM ที่ Kaggle การันตี. RAM Guard ตั้งเพดาน **24,576 MiB (24 GiB)** และอาจอนุญาตน้อยกว่านี้ตาม RAM ที่ว่างจริง, ขีดจำกัด cgroup และพื้นที่เผื่อระบบ. ต้นไม้ใหญ่ยังถูกปฏิเสธได้ตามปกติ. Solver cache จำกัด 4 GiB และอยู่ในโฟลเดอร์ชั่วคราวของ Run session.

## 1. Build ครั้งเดียว

1. นำเข้า [bakdaeng_build.ipynb](bakdaeng_build.ipynb) เป็น Notebook แบบ Private. เปิด Internet ใช้ CPU ไม่ต้องแนบ Secrets หรือชาร์ต.
2. Run All. Build clone `bakdaeng-kaggle-phase1`, ใช้ heavy profile, Rust 1.85.1 และ build แบบ `--locked` ตามสคริปต์. ตั้ง `EXPECTED_COMMIT` เพื่อ build จาก SHA เดิมโดยไม่ตามหัว branch; ดู SHA ที่ build แล้วใน `bakdaeng-build.json`. Runner จะเก็บ lock ที่ใช้จริง.
3. จาก `/kaggle/working/output/` นำ **ทุกไฟล์ด้านล่าง** ไปสร้าง Kaggle **Private** Dataset ในโฟลเดอร์เดียวกัน. เพิ่มชาร์ตส่วนตัว 3 ไฟล์เอง ไม่ใส่ Secrets ใน Dataset หรือ GitHub. ตัว binary และ bridge ต้องมาจาก Build เดียวกัน.

```text
personal-solver-linux
mcp_http_bridge.py
requirements.txt
Cargo.lock
LICENSE
bakdaeng-build.json
n8_rc_100bb_v1.0.json
n8_rc_200bb_v1.1.json
range-config.json
```

ตัวอย่างโครงสร้าง config คือ [range-config.example.json](../phase4b/range-config.example.json); ชื่อไฟล์ใน config ต้องตรงกับชื่อจริง.

## 2. Run แบบไม่คอมไพล์

ใช้ [คู่มือ Gatekeeper เฟส 2](../gatekeeper/DEPLOY_STEPS.md) เพื่อ deploy และตั้งค่าตัวกลางก่อน

1. นำเข้า [bakdaeng_run.ipynb](bakdaeng_run.ipynb) เป็น Private Notebook เปิด Internet. ใช้ **Interactive Session** ไม่ใช่ Save & Run All. Add Input → เลือก Private Dataset แล้วใส่ path โฟลเดอร์จริงใน `DATASET_DIR` (ใต้ `/kaggle/input/`).
2. เปิด Kaggle Secrets และให้ Notebook นี้เข้าถึง `WORKER_REGISTER_URL` กับ `INTERNAL_BRIDGE_SECRET`. ใช้ secret ที่สุ่มอย่างน้อย 32 อักขระ เช่น ค่าจาก `secrets.token_hex(32)`; ต้องตรงกับ registry ฝั่งของคุณ. ห้ามใส่ค่าจริงใน Notebook, Dataset หรือ GitHub.
3. Run All. Notebook ตรวจ CPU, checksum, middleware auth, MCP initialize และ tools/list ทั้ง loopback และ Tunnel **ไม่สั่ง Solve**. ข้อความ **Bak-Daeng Ready** จะแสดงเมื่อ registry ตอบ 2xx เท่านั้น.
4. ปล่อย cell สุดท้ายรันต่อ. Interrupt cell หรือ Stop Session เพื่อปิด. Quick Tunnel ใช้ URL ใหม่ทุก session. เมื่อ Notebook ปิดหรือ Kaggle ยุติ session ก็เรียก Solver ไม่ได้; ไม่ใช่บริการออนไลน์ถาวร.

### สัญญากับ registry

`WORKER_REGISTER_URL` ต้องเป็น HTTPS endpoint ที่คุณควบคุมและตั้งให้รับ `POST` โดยไม่ redirect. Notebook ส่ง:

```http
Authorization: Bearer <INTERNAL_BRIDGE_SECRET>
Content-Type: application/json
```

```json
{"backend_url":"https://example-random.trycloudflare.com"}
```

`WORKER_REGISTER_URL` ต้องลงท้ายด้วย `/internal/register`. Notebook ส่ง origin เปล่า ไม่ต่อ `/mcp`; Gatekeeper เป็นฝ่ายต่อ path เองเมื่อส่งคำขอ. Notebook รายงานตัวหนึ่งครั้งต่อการเริ่ม session. Binary และ Bridge จากเฟส 1 ยังใช้ได้ ไม่ต้อง build ใหม่.

### ใช้ MCP ผ่าน URL ที่ registry ส่งต่อ

- `POST /mcp` รับ MCP JSON-RPC แบบ Streamable HTTP **JSON response เท่านั้น**; Quick Tunnel ไม่รองรับ SSE. ไม่มี session ID ฝั่ง HTTP; ตัว solver เป็น STDIO process เดียวและใช้ async lock ไม่ให้ RPC ชนกัน.
- Gatekeeper ที่เรียก upstream จะใส่ `X-Bridge-Secret: <INTERNAL_BRIDGE_SECRET>` ทุก request. ไม่มี secret หรือผิดได้ 403. **ห้าม** ฝัง secret ใน browser frontend หรือ URL.
- `GET /health` ตอบสถานะ worker โดยไม่เผยชาร์ต, ข้อมูล Solve, URL registry หรือ Secrets.
- `solve_spot` ใน heavy profile บอกความสามารถ multi-sizing และแนะนำ N8 R&C NL2 rake `rate: 0.05`, `cap_bb: 3.0`; เป็นคำแนะนำ ไม่แก้ค่าของมือโดยอัตโนมัติ และไม่รวม Jackpot/ค่าธรรมเนียมอื่น. ระบุ rake ให้ตรงกับมือที่ศึกษา.
- ชาร์ตไม่ถูกแนบไปกับ registration, แต่ผู้ถือ secret สามารถเรียก solver tools ที่อ่านข้อมูลจากชาร์ตได้. URL แบบสุ่มไม่ใช่การยืนยันตัวตน. หาก secret หลุดให้หยุด session และเปลี่ยนทันที.

อ้างอิง: [Kaggle Notebooks](https://www.kaggle.com/docs/notebooks) · [Kaggle Datasets](https://www.kaggle.com/docs/datasets) · [Kaggle Secrets](https://github.com/Kaggle/kaggle-cli/blob/main/docs/kernels.md) · [Cloudflare Quick Tunnels](https://developers.cloudflare.com/tunnel/get-started/quick-tunnels/) · [cloudflared release/checksums](https://github.com/cloudflare/cloudflared/releases/expanded_assets/2026.12.0)
