# Personal Solver Phase 4C

Phase 4C เพิ่ม `parse_hand_history` สำหรับ Natural8/GG Rush & Cash NLHE ภาษาอังกฤษ ใช้แฮนด์ที่เล่นจบแล้วหนึ่งแฮนด์ต่อคำขอ เครื่องมืออ่านข้อมูลเพื่อการศึกษาแบบ offline และตั้งค่า `auto_solve` เป็น `false` ทุกครั้ง

## เรียกผ่าน MCP

ส่ง `hand_history` เป็นข้อความ UTF-8 หนึ่งแฮนด์ รองรับ BOM, LF และ CRLF จำกัด 64 KiB และ 512 บรรทัด ระบุ `range_set` เป็น `100bb` หรือ `200bb` เพื่อขอ mapping จากชาร์จท้องถิ่น หากเว้นค่า เครื่องมือจะคืนผลการอ่านและ `available_range_sets` ที่ตรวจโหลดได้ เปิด `allow_shorthanded_6max_proxy` ด้วยค่า `true` เมื่อต้องการใช้ 6-max chart proxy สำหรับโต๊ะ 3–5 คน

| ฟิลด์ | ความหมาย |
| --- | --- |
| `status` | `OK` เมื่อส่งต่อให้ prepare ได้, `PARSED_UNSUPPORTED` เมื่ออ่านได้แต่มีเงื่อนไขที่ block, `ERROR` เมื่อข้อมูลไม่ผ่านการตรวจ |
| `accounting_status` | `MATCH`, `MISMATCH`, `UNVERIFIED` หรือ `NOT_REPORTED` ตามหลักฐานการลงเงินและ SUMMARY |
| `ledger` | เหตุการณ์ตามลำดับ ยอดเงินที่ลงจริง ยอดคืน เงินจากภายนอก ยอด pot ก่อนและหลัง และสถานะชิป |
| `street_snapshots` | บอร์ดและ pot เริ่มต้นของแต่ละ street รวมผู้เล่นที่ all-in ในจำนวนผู้มีสิทธิ์ลุ้น pot |
| `observed_fees` | Rake, Jackpot, Bingo, Fortune และ Tax แยกกัน ฟิลด์ที่ไม่ปรากฏมีค่า `null` |
| `preflop_line` | Action จริงพร้อมยอด raise-to, increment, paid delta และบริบทอย่าง limp, squeeze หรือ cold call |
| `actual_postflop_line` และ `sizing_hints` | Action และ chance ตามลำดับ ขนาดเดิมพันเป็นคำใบ้สำหรับตั้ง tree |
| `solver_root` | ข้อมูล flop heads-up ที่ตรวจได้ `diagnostic_only` เมื่อถูก block และ `prepare_only` เมื่อส่งต่อให้ prepare ได้ |
| `prepare_spot_input` | ใช้กับ MCP `prepare_spot` โดยตรงเมื่อ `ready_to_prepare=true` รวม SHA-256 ของ source ที่ตรวจไว้ |
| `required_solver_config` | Rake, tree และ settings ที่ต้องกำหนดก่อนเรียก solve โดยเจตนา |

จำนวนเงินในฟิลด์ `*_cents` เป็น integer cents ยอดสรุปเป็นข้อความทศนิยมสองหลัก ฟิลด์ `*_bb` หารด้วย big blind จริงของแฮนด์ Solver chips ใช้ 100 chips ต่อ 1 BB การแปลงสำหรับ flop root ต้องลงตัวก่อนส่ง prepare ขนาด bet คำนวณจาก effective bet หารด้วย pot ก่อน action ส่วน raise increment คิดเทียบ pot ก่อน action บวก to-call

## การเลือกชาร์จและผลที่ถูก block

รองรับลำดับ open, call และ re-raise แบบ heads-up เมื่อทุก Spot และ action ตรงกับชาร์จที่เลือก ลำดับ 3BP, 4BP หรือสูงกว่าต้องมีชื่อ Spot ที่ตรงทุกตำแหน่ง ขนาด preflop จริงยังอยู่ในผล การจับคู่ด้วยลำดับ action จะเตือน `PREFLOP_SIZING_APPROXIMATION` และการเลือกชาร์จต่างจาก depth จริงจะเตือน `STACK_DEPTH_APPROXIMATION`

| ตัวอย่างสถานะ | ผลต่อ mapping |
| --- | --- |
| `NO_FLOP` หรือ `MULTIWAY_FLOP_UNSUPPORTED` | HU depth, OOP/IP, solver root และ prepare input เป็น `null` |
| `PREFLOP_ALLIN_UNSUPPORTED` ใน HU | คงตำแหน่งและ depth สำหรับวินิจฉัย Solver root เป็น `null` |
| `CASH_DROP_CHART_UNSUPPORTED` | คืน ledger และ HU root ที่ยืนยันได้เพื่อวินิจฉัย ช่อง prepare เป็น `null` |
| `SHORT_HANDED_TABLE_UNSUPPORTED` หรือ `SHORT_HANDED_PROXY_OPT_IN_REQUIRED` | โต๊ะ 2 คนถูก block เสมอ โต๊ะ 3–5 คนต้อง opt in และผ่านเงื่อนไขอื่น |
| `UNSUPPORTED_PREFLOP_LINE` หรือ `SPOT_NOT_FOUND` | ลำดับ limp, squeeze, third-party investment หรือ Spot ที่ไม่ตรงจะหยุดที่ผลวินิจฉัย |
| `CHIP_CONVERSION_UNSUPPORTED` | จำนวนเงินสำหรับ root แปลงเป็น engine chips ไม่ลงตัวหรืออยู่นอกขอบเขต |
| `RIT_UNSUPPORTED` หรือ `EV_CASHOUT_UNSUPPORTED` | คืนบอร์ดและ settlement ที่อ่านได้เพื่อวินิจฉัย การรองรับรูปแบบ exporter ที่ต่างจากชุดทดสอบยังต้องตรวจด้วยแฮนด์ต้นฉบับ |
| `MONEY_ACCOUNTING_MISMATCH` หรือ `UNRECOGNIZED_MONETARY_EVENT` | ปิดการส่ง prepare เมื่อยอดสรุปขัดแย้งหรือหลักฐานการลงเงินไม่ครบ |

เมื่อ mapping ผ่าน ให้ใช้ `prepare_spot_input` ตามเดิม ถ้า chart ถูกแก้หลังการ map ตัว `prepare_spot` คืน `RANGE_SOURCE_CHANGED` ให้เรียก parse ใหม่ด้วย chart ที่ยืนยันแล้ว หากไพ่จริงที่รู้ไม่อยู่ใน range ตัว prepare จะคืน `COMBO_NOT_IN_RANGE` และคง chart ตามเดิม เลือก rake, tree และ settings สำหรับการศึกษาก่อนเรียก `solve_spot` แล้วตามผลผ่าน `manage_solutions` และ `query_solution` ค้นหา action ที่ engine มีจริงก่อนประกอบ query node

## Provenance ของ solution

`manage_solutions(action=inspect)` และ `query_solution` เพิ่ม `range_provenance` ข้อมูลมาจาก snapshot ใน `input.json` ของ solution ที่ตรวจ checksum แล้ว Batch ส่ง provenance ที่ระดับ solution ครั้งเดียว สถานะ `verified` มี source version, SHA-256, action paths และ override audit ส่วน `manual` ระบุ classification เดิม และ `legacy_unavailable` ใช้เมื่อไม่มี snapshot พอจะยืนยัน Override แยก normal, explicit และ no-op โดย `reported_by_client` อธิบายที่มาของคำยืนยัน

## Windows build และ automated tests

ใช้ Windows x64, Rust 1.85.1, Sandy Bridge และ static CRT ตาม workflow ของสาขา `phase4c-hand-history` ชุด CI ใช้ synthetic hand histories และ mock charts โปรดเก็บไฟล์แฮนด์จริงและผลการตรวจ Golden ไว้ในโฟลเดอร์ local-only นอก checkout

- `phase4b/test-provenance.py` ตรวจ normal/no-op cache reuse ทั้ง cold, warm และ restart รวม manual/legacy และ integrity
- `phase4c/test-parser.py` ตรวจ schema, ตั้งค่าเงิน, ledger, Cash Drop, RIT, EV Cashout, position และ null contracts
- `phase4c/test-integration.py` ตรวจ mapping และ workflow ผ่าน MCP ด้วย solve tree แบบ check-only ภายใต้ขอบเขตที่กำหนด
