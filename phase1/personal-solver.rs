// SPDX-License-Identifier: AGPL-3.0-or-later
use postflop_solver::*;
use serde_json::{Value,json};
use sha2::{Sha256,Digest};
use std::{fs,io::{self,Read,Write,BufRead},path::{Path,PathBuf},process::{Command,Stdio},time::{Instant,Duration},os::windows::io::AsRawHandle,sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}}};
use windows_sys::Win32::{Foundation::CloseHandle,System::{JobObjects::*,SystemInformation::{GlobalMemoryStatusEx,MEMORYSTATUSEX},ProcessStatus::{GetProcessMemoryInfo,PROCESS_MEMORY_COUNTERS},Threading::{GetCurrentProcess,CreateMutexW,WaitForSingleObject,ReleaseMutex,CreateEventW,OpenEventW,SetEvent,EVENT_MODIFY_STATE}}};
const ENGINE:&str="9d1509fe5077d019825f833eed04b16d342dfda1";
const MIB:u64=1048576;
const QUOTA:u64=1024*MIB;
type R<T>=Result<T,String>;
fn fail(s:&str)->String{s.into()}
fn available()->R<u64>{unsafe{let mut m:MEMORYSTATUSEX=std::mem::zeroed();m.dwLength=std::mem::size_of::<MEMORYSTATUSEX>() as u32;if GlobalMemoryStatusEx(&mut m)==0{Err(fail("SAFETY_GUARD_UNAVAILABLE"))}else{Ok(m.ullAvailPhys)}}}
fn memory()->R<(usize,usize)>{unsafe{let mut m:PROCESS_MEMORY_COUNTERS=std::mem::zeroed();m.cb=std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;if GetProcessMemoryInfo(GetCurrentProcess(),&mut m,m.cb)==0{Err(fail("SAFETY_GUARD_UNAVAILABLE"))}else{Ok((m.PeakWorkingSetSize,m.PeakPagefileUsage))}}}
fn root()->R<PathBuf>{let p=PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA missing")?).join("PersonalSolver").join("cache");fs::create_dir_all(&p).map_err(err)?;Ok(p)}
fn err(e:impl std::fmt::Display)->String{e.to_string()}
fn read(p:&Path)->R<Value>{let f=fs::File::open(p).map_err(err)?;if f.metadata().map_err(err)?.len()>16*MIB{return Err(fail("INVALID_INPUT: JSON too large"));}serde_json::from_reader(f).map_err(err)}
fn write(p:&Path,v:&Value)->R<()>{let mut f=fs::File::create(p).map_err(err)?;serde_json::to_writer_pretty(&mut f,v).map_err(err)?;f.sync_all().map_err(err)}
fn digest(v:&Value)->R<String>{Ok(format!("{:x}",Sha256::digest(serde_json::to_vec(v).map_err(err)?)))}
fn filehash(p:&Path)->R<String>{let mut f=fs::File::open(p).map_err(err)?;let mut h=Sha256::new();let mut b=[0;65536];loop{let n=f.read(&mut b).map_err(err)?;if n==0{break}h.update(&b[..n]);}Ok(format!("{:x}",h.finalize()))}
fn text(v:&Value)->R<&str>{v.as_str().ok_or_else(||fail("INVALID_INPUT: expected string"))}
fn number(v:&Value,min:f64,max:f64)->R<f64>{v.as_f64().filter(|x|x.is_finite()&&*x>=min&&*x<=max).ok_or_else(||fail("INVALID_INPUT: numeric bounds"))}
fn integer(v:&Value,min:u64,max:u64)->R<u64>{v.as_u64().filter(|x|*x>=min&&*x<=max).ok_or_else(||fail("INVALID_INPUT: integer bounds"))}
fn chips(v:&Value,min:f64)->R<i32>{let n=number(v,min,1000000.)?*100.;if (n-n.round()).abs()>1e-6{return Err(fail("INVALID_INPUT: BB resolution is 0.01"));}Ok(n.round() as i32)}
fn weighted(s:&str)->R<Range>{if s.len()>20000{return Err(fail("INVALID_INPUT: range too long"))}let mut seen=vec![false;1326];let mut out=vec![0f32;1326];for token in s.split(','){let t=token.trim();let (hand,w)=match t.split_once(':'){Some((h,w))=>(h,w.parse::<f32>().map_err(err)?),None=>(t,1.)};if !w.is_finite()||!(0.0..=1.0).contains(&w){return Err(fail("INVALID_INPUT: range weight"))}let r:Range=hand.parse().map_err(err)?;for (i,&a) in r.raw_data().iter().enumerate(){if a>0.{if seen[i]{return Err(fail("INVALID_INPUT: overlapping range tokens"))}seen[i]=true;out[i]=w*a;}}}Range::from_raw_data(&out)}
fn size(v:&Value)->R<String>{let a=v.as_array().ok_or("INVALID_INPUT: size array required")?;if a.len()>8{return Err(fail("INVALID_INPUT: maximum eight sizes"))}let mut s=Vec::new();for x in a{let t=text(x)?;if t.len()>32||t.is_empty()||t.contains(','){return Err(fail("INVALID_INPUT: size token"))}s.push(t)}Ok(s.join(","))}
fn pair(v:&Value)->R<BetSizeOptions>{BetSizeOptions::try_from((size(&v["bet"])?.as_str(),size(&v["raise"])?.as_str()))}
fn resolve(v:&Value)->R<(Value,CardConfig,TreeConfig,u32,f64,f32,bool)>{
 if text(&v["schema_version"])?!="1.0"{return Err(fail("INVALID_INPUT: schema"))}
 let street=text(&v["street"])?;let river=match street{"river"=>true,"turn"=>false,_=>return Err(fail("INVALID_INPUT: street"))};
 let a=v["board"].as_array().ok_or("INVALID_INPUT: board")?;if a.len()!=if river{5}else{4}{return Err(fail("INVALID_INPUT: board length"))}
 let mut board=Vec::new();let mut mask=0u64;for c in a{let id=card_from_str(text(c)?)?;if id>=52||mask&(1<<id)!=0{return Err(fail("INVALID_INPUT: duplicate card"))}mask|=1<<id;board.push(id);}
 let ranges=[weighted(text(&v["ranges"]["oop"])?)?,weighted(text(&v["ranges"]["ip"])?)?];let h0=ranges[0].get_hands_weights(mask).0;let h1=ranges[1].get_hands_weights(mask).0;
 if !h0.iter().any(|&(a,b)|h1.iter().any(|&(c,d)|a!=c&&a!=d&&b!=c&&b!=d)){return Err(fail("INVALID_INPUT: no compatible combos"))}
 let mut flop=[board[0],board[1],board[2]];flop.sort_unstable();let cards=CardConfig{range:ranges,flop,turn:board[3],river:if river{board[4]}else{NOT_DEALT}};
 let pot=chips(&v["starting_pot_bb"],0.01)?;let stack=chips(&v["effective_stack_bb"],0.01)?;
 let rate=number(&v["rake"]["rate"],0.,1.)?;let cap=chips(&v["rake"]["cap_bb"],0.)?;
 let source=text(&v["range_source"])?;if !["benchmark","reference_solver","assumed","manual"].contains(&source){return Err(fail("INVALID_INPUT: range_source"))}
 let t=&v["tree"];let turn=if river{Default::default()}else{[pair(&t["turn"]["oop"])?,pair(&t["turn"]["ip"])?]};
 let r=[pair(&t["river"]["oop"])?,pair(&t["river"]["ip"])?];
 let donk=if river||t["river"]["donk"].is_null(){None}else{Some(DonkSizeOptions::try_from(size(&t["river"]["donk"])?.as_str())?)};
 let config=TreeConfig{initial_state:if river{BoardState::River}else{BoardState::Turn},starting_pot:pot,effective_stack:stack,rake_rate:rate,rake_cap:cap as f64,flop_bet_sizes:Default::default(),turn_bet_sizes:turn,river_bet_sizes:r,turn_donk_sizes:None,river_donk_sizes:donk,add_allin_threshold:number(&t["add_allin_threshold"],0.,10.)?,force_allin_threshold:number(&t["force_allin_threshold"],0.,10.)?,merging_threshold:number(&t["merging_threshold"],0.,1.)?};
 let s=&v["settings"];let max=integer(&s["max_iterations"],1,100000)? as u32;let limit=number(&s["time_limit_s"],0.001,3600.)?;let pct=number(&s["target_pct_pot"],0.000001,100.)?;let compression=s["compression"].as_bool().ok_or("INVALID_INPUT: compression boolean")?;
 Ok((v.clone(),cards,config,max,limit,(pct*pot as f64/100.) as f32,compression))
}
fn valid_id(id:&str)->R<()>{if id.len()==64&&id.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase()){Ok(())}else{Err(fail("INVALID_INPUT: solution_id"))}}
fn total_size(p:&Path)->R<u64>{let mut n=0u64;for e in fs::read_dir(p).map_err(err)?{let e=e.map_err(err)?;let t=e.file_type().map_err(err)?;if t.is_dir(){n=n.saturating_add(total_size(&e.path())?)}else if t.is_file(){n=n.saturating_add(e.metadata().map_err(err)?.len())}}Ok(n)}
fn verify(p:&Path,id:&str)->R<Value>{let m=read(&p.join("meta.json"))?;if m["solution_id"]!=id||m["engine_commit"]!=ENGINE||m["schema_version"]!="1.0"{return Err(fail("CACHE_CORRUPTED: identity"))}for name in ["input.json","summary.json","solution.bin","tree.json"]{if m["checksums"][name]!=filehash(&p.join(name))?{return Err(fail("CACHE_CORRUPTED: checksum"))}}Ok(read(&p.join("summary.json"))?)}
fn dump(tree:&mut ActionTree,path:&mut Vec<String>,rows:&mut Vec<Value>)->R<()>{if tree.is_terminal_node(){return Ok(())}let actions=tree.available_actions().to_vec();rows.push(json!({"path":path,"chance_before":tree.is_chance_node(),"actions":actions.iter().map(|a|format!("{a:?}")).collect::<Vec<_>>()}));for a in actions{tree.play(a)?;path.push(format!("{a:?}"));dump(tree,path,rows)?;path.pop();tree.undo()?;}Ok(())}
fn solve(v:&Value,budget:u64)->R<Value>{
 let (input,cards,config,max,limit,target,compression)=resolve(v)?;
 let id=digest(&json!({"engine_commit":ENGINE,"format":"phase1-native-v1","input":input}))?;let cache=root()?;let dest=cache.join(&id);
 if dest.exists(){let mut s=verify(&dest,&id)?;if s["target_reached"]==true{s["cache_hit"]=json!(true);return Ok(s)}return Err(fail("TARGET_NOT_REACHED: cached partial exists; delete explicitly before retry"))}
 let t=Instant::now();let tree=ActionTree::new(config.clone())?;let mut game=PostFlopGame::with_config(cards,tree)?;let build=t.elapsed().as_secs_f64()*1000.;
 let (normal,compressed)=game.memory_usage();let estimate=if compression{compressed}else{normal};
 if estimate.saturating_add(32*MIB)>budget||estimate.saturating_add(32*MIB)>available()?*60/100{return Err(fail("MEMORY_BUDGET_EXCEEDED"))}
 let t=Instant::now();game.allocate_memory(compression);let allocation=t.elapsed().as_secs_f64()*1000.;
 let t=Instant::now();let mut done=0;let mut exp=compute_exploitability(&game);let mut history=vec![json!({"iteration":0,"chips":exp})];
 let stop=loop{if !exp.is_finite(){return Err(fail("WORKER_CRASH: nonfinite exploitability"))}if exp<=target{break "TARGET_REACHED"}if done>=max{break "MAX_ITERATIONS_REACHED"}if t.elapsed().as_secs_f64()>=limit{break "TIME_LIMIT_REACHED"}solve_step(&game,done);done+=1;if done%10==0||done==max||t.elapsed().as_secs_f64()>=limit{exp=compute_exploitability(&game);history.push(json!({"iteration":done,"chips":exp}));}};
 let solve_ms=t.elapsed().as_secs_f64()*1000.;finalize(&mut game);game.set_target_storage_mode(BoardState::River)?;
 let tmp=cache.join(format!(".pending-{}",std::process::id()));fs::create_dir(&tmp).map_err(err)?;
 let result=(||->R<Value>{
 write(&tmp.join("input.json"),&input)?;
 save_data_to_file(&game,&id,tmp.join("solution.bin"),None)?;
 let mut audit=ActionTree::new(config.clone())?;let mut rows=Vec::new();dump(&mut audit,&mut Vec::new(),&mut rows)?;write(&tmp.join("tree.json"),&json!({"abstract_nodes":rows,"chance_cards":"query actual via river:<card>"}))?;
 let (ws,commit)=memory()?;let summary=json!({"solution_id":id,"input_hash":id,"schema_version":"1.0","engine_version":"0.1.0","engine_commit":ENGINE,"build_target":"x86_64-pc-windows-msvc/sandybridge","cache_hit":false,"status":if exp<=target{"OK"}else{"TARGET_NOT_REACHED"},"stop_reason":stop,"target_reached":exp<=target,"iterations":done,"tree_nodes":game.benchmark_node_count(),"tree_build_time_ms":build,"allocation_time_ms":allocation,"solve_time_ms":solve_ms,"estimated_memory_bytes":estimate,"peak_working_set_bytes":ws,"peak_commit_bytes":commit,"compression":compression,"exploitability_chips":exp,"exploitability_bb":exp/100.,"exploitability_pct_pot":100.*exp/config.starting_pot as f32,"convergence_history":history,"ev_baseline":"decision_point_fold_zero"});
 write(&tmp.join("summary.json"),&summary)?;let mut checks=json!({});for name in ["input.json","summary.json","solution.bin","tree.json"]{checks[name]=json!(filehash(&tmp.join(name))?)}
 write(&tmp.join("meta.json"),&json!({"solution_id":id,"schema_version":"1.0","engine_commit":ENGINE,"checksums":checks,"created_unix_s":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(err)?.as_secs()}))?;
 if total_size(&cache)?>QUOTA{return Err(fail("CACHE_QUOTA_EXCEEDED"))}fs::rename(&tmp,&dest).map_err(err)?;Ok(summary)
 })();if result.is_err(){let _=fs::remove_dir_all(&tmp);}result
}
fn token(a:&Action)->String{format!("{a:?}")}
fn query(v:&Value,budget:u64)->R<Value>{
 let id=text(&v["solution_id"])?;valid_id(id)?;let p=root()?.join(id);let summary=verify(&p,id)?;let input=read(&p.join("input.json"))?;
 let (mut g,memo):(PostFlopGame,String)=load_data_from_file(p.join("solution.bin"),Some(budget.saturating_sub(32*MIB)))?;if memo!=id{return Err(fail("CACHE_CORRUPTED: memo"))}
 let path=v["node_path"].as_array().ok_or("INVALID_INPUT: node_path")?;if path.len()>128{return Err(fail("INVALID_INPUT: path length"))}
 for item in path{let t=text(item)?;if g.is_terminal_node(){return Err(fail("INVALID_INPUT: terminal path"))}if g.is_chance_node(){let c=card_from_str(t.strip_prefix("river:").ok_or("INVALID_INPUT: river:<card> expected")?)?;if c>=52||g.possible_cards()&(1u64<<c)==0{return Err(fail("INVALID_INPUT: impossible river"))}g.play(c as usize);}else{let a=g.available_actions();let i=a.iter().position(|x|token(x)==t).ok_or("INVALID_INPUT: unavailable action")?;g.play(i);}}
 let board=g.current_board().into_iter().map(card_to_string).collect::<R<Vec<_>>>()?;let b=g.total_bet_amount();let pot=input["starting_pot_bb"].as_f64().ok_or("CACHE_CORRUPTED")?+(b[0]+b[1]) as f64/100.;
 let mut result=json!({"solution_id":id,"schema_version":"1.0","status":summary["status"],"target_reached":summary["target_reached"],"node_path":path,"current_board":board,"pot_bb":pot,"ev_baseline":"decision_point_fold_zero","node_type":if g.is_terminal_node(){"terminal"}else if g.is_chance_node(){"chance"}else{"decision"}});
 if g.is_terminal_node(){return Ok(result)}if g.is_chance_node(){result["possible_cards"]=json!((0..52u8).filter(|c|g.possible_cards()&(1u64<<*c)!=0).map(card_to_string).collect::<R<Vec<_>>>()?);return Ok(result)}
 let player=g.current_player();g.cache_normalized_weights();let actions=g.available_actions();let n=g.private_cards(player).len();let names=holes_to_strings(g.private_cards(player))?;let w=g.weights(player);let nw=g.normalized_weights(player);let strategy=g.strategy();let ev=g.expected_values_detail(player);let equity=g.equity(player);let evs=g.expected_values(player);
 let sum:f32=nw.iter().sum();let mut aggregate=Vec::new();for j in 0..actions.len(){let f:f32=(0..n).map(|i|if nw[i]>0.{nw[i]*strategy[j*n+i]}else{0.}).sum();aggregate.push(if sum>0.{Some(f/sum)}else{None})}
 let range_ev:f32=(0..n).map(|i|if nw[i]>0.{nw[i]*evs[i]/100.}else{0.}).sum();
 let filter=v["combo"].as_str();let wanted=if let Some(s)=filter{Some(weighted(s)?)}else{None};let offset=v["offset"].as_u64().unwrap_or(0) as usize;let limit=v["limit"].as_u64().unwrap_or(100).clamp(1,200) as usize;
 let mut rows=Vec::new();for i in 0..n{let (a,b)=g.private_cards(player)[i];if wanted.as_ref().is_some_and(|r|r.get_weight_by_cards(a,b)<=0.){continue}let defined=nw[i]>0.;rows.push(json!({"combo":names[i],"weight":w[i],"normalized_weight":nw[i],"action_frequencies":(0..actions.len()).map(|j|if defined{Some(strategy[j*n+i])}else{None}).collect::<Vec<_>>(),"action_ev_bb":(0..actions.len()).map(|j|if defined{Some(ev[j*n+i]/100.)}else{None}).collect::<Vec<_>>(),"ev_loss_bb":(0..actions.len()).map(|j|if defined{Some(((0..actions.len()).map(|k|ev[k*n+i]).fold(f32::NEG_INFINITY,f32::max)-ev[j*n+i])/100.)}else{None}).collect::<Vec<_>>(),"equity":if defined{Some(equity[i])}else{None},"ev_bb":if defined{Some(evs[i]/100.)}else{None}}))}
 result["current_player"]=json!(if player==0{"oop"}else{"ip"});result["available_actions"]=json!(actions.iter().map(token).collect::<Vec<_>>());result["range_action_frequencies"]=json!(aggregate);result["range_ev_bb"]=json!(if sum>0.{Some(range_ev/sum)}else{None});result["total_combos"]=json!(rows.len());result["combos"]=json!(rows.into_iter().skip(offset).take(limit).collect::<Vec<_>>());Ok(result)
}
fn manage(v:&Value)->R<Value>{let p=root()?;match text(&v["action"])?{"list"=>{let mut rows=Vec::new();for e in fs::read_dir(&p).map_err(err)?{let e=e.map_err(err)?;let id=e.file_name().to_string_lossy().to_string();if valid_id(&id).is_ok(){rows.push(json!({"solution_id":id,"summary":read(&e.path().join("summary.json")).ok()}))}}Ok(json!({"solutions":rows,"storage_bytes":total_size(&p)?,"quota_bytes":QUOTA}))},"inspect"=>{let id=text(&v["solution_id"])?;valid_id(id)?;verify(&p.join(id),id)},"delete"=>{let id=text(&v["solution_id"])?;valid_id(id)?;if v["confirm"]!=true{return Err(fail("INVALID_INPUT: confirm deletion"))}fs::remove_dir_all(p.join(id)).map_err(err)?;Ok(json!({"status":"DELETED","solution_id":id}))},"export"=>{let id=text(&v["solution_id"])?;valid_id(id)?;let from=p.join(id);verify(&from,id)?;let to=PathBuf::from(text(&v["destination"])?);fs::create_dir(&to).map_err(err)?;for n in ["meta.json","input.json","summary.json","solution.bin","tree.json"]{fs::copy(from.join(n),to.join(n)).map_err(err)?;}Ok(json!({"status":"EXPORTED","destination":to}))},_=>Err(fail("INVALID_INPUT: unsupported manage action"))}}
fn worker(v:&Value,budget:u64)->R<Value>{rayon::ThreadPoolBuilder::new().num_threads(4).build_global().map_err(err)?;match text(&v["operation"])?{"solve_spot"=>solve(&v["input"],budget),"query_solution"=>query(&v["input"],budget),"manage_solutions"=>manage(&v["input"]),_=>Err(fail("INVALID_INPUT: operation"))}}
fn output(r:R<Value>)->Value{match r{Ok(v)=>v,Err(e)=>json!({"status":"ERROR","error":e})}}
struct Handle(windows_sys::Win32::Foundation::HANDLE);impl Drop for Handle{fn drop(&mut self){unsafe{CloseHandle(self.0);}}}
fn wide(s:&str)->Vec<u16>{s.encode_utf16().chain(Some(0)).collect()}
fn active_path()->R<PathBuf>{Ok(root()?.join(".active-job.json"))}
fn control(v:&Value)->R<Value>{
 let active=active_path()?;let m=match read(&active){Ok(m)=>m,Err(_) =>return Ok(json!({"status":"IDLE"}))};
 let name=wide(text(&m["event"])?);
 let event=Handle(unsafe{OpenEventW(EVENT_MODIFY_STATE|0x00100000,0,name.as_ptr())});
 if event.0.is_null(){return Ok(json!({"status":"IDLE"}))}
 if v["action"]=="status"{return Ok(json!({"status":"RUNNING","job_id":m["job_id"],"operation":m["operation"],"worker_pid":m["worker_pid"],"cancel_requested":unsafe{WaitForSingleObject(event.0,0)}==0}))}
 if v["job_id"]!=m["job_id"]{return Err(fail("INVALID_INPUT: matching job_id required"))}
 if unsafe{SetEvent(event.0)}==0{return Err(fail("CANCEL_FAILED"))}
 Ok(json!({"status":"CANCEL_REQUESTED","job_id":m["job_id"]}))
}
struct Active(PathBuf);impl Drop for Active{fn drop(&mut self){let _=fs::remove_file(&self.0);}}
fn supervise(v:&Value)->R<Value>{supervise_cancel(v,None)}
fn supervise_cancel(v:&Value,cancel:Option<&AtomicBool>)->R<Value>{
 if cancel.is_some_and(|c|c.load(Ordering::Acquire)){return Err(fail("CANCELLED"))}
 if v["operation"]=="manage_solutions" && (v["input"]["action"]=="status"||v["input"]["action"]=="cancel"){return control(&v["input"])}

 let mutex_name:Vec<u16>="Local\\PersonalSolver-v1-cache".encode_utf16().chain(Some(0)).collect();let mutex=Handle(unsafe{CreateMutexW(std::ptr::null(),0,mutex_name.as_ptr())});if mutex.0.is_null(){return Err(fail("SAFETY_GUARD_UNAVAILABLE: mutex"))}let wait=unsafe{WaitForSingleObject(mutex.0,0)};if wait!=0&&wait!=128{return Err(fail("BUSY: active job"))}
 struct Lock(Handle);impl Drop for Lock{fn drop(&mut self){unsafe{ReleaseMutex(self.0.0);}}}let _lock=Lock(mutex);
 let avail=available()?;let budget=(2560*MIB).min(avail*60/100);if budget<64*MIB{return Err(fail("MEMORY_PRESSURE"))}
 let job=Handle(unsafe{CreateJobObjectW(std::ptr::null(),std::ptr::null())});if job.0.is_null(){return Err(fail("SAFETY_GUARD_UNAVAILABLE: create job"))}
 let mut limits:JOBOBJECT_EXTENDED_LIMIT_INFORMATION=unsafe{std::mem::zeroed()};limits.BasicLimitInformation.LimitFlags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE|JOB_OBJECT_LIMIT_PROCESS_MEMORY;limits.ProcessMemoryLimit=budget as usize;
 if unsafe{SetInformationJobObject(job.0,JobObjectExtendedLimitInformation,&limits as *const _ as *const _,std::mem::size_of_val(&limits) as u32)}==0{return Err(fail("SAFETY_GUARD_UNAVAILABLE: job limits"))}
 let p=root()?;let report=p.join(format!(".worker-{}.json",std::process::id()));let out=fs::File::create(&report).map_err(err)?;
 let mut child=Command::new(std::env::current_exe().map_err(err)?).arg("--worker").arg(budget.to_string()).stdin(Stdio::piped()).stdout(Stdio::from(out)).stderr(Stdio::inherit()).spawn().map_err(err)?;
 if unsafe{AssignProcessToJobObject(job.0,child.as_raw_handle() as _)}==0{let _=child.kill();let _=child.wait();let _=fs::remove_file(&report);return Err(fail("SAFETY_GUARD_UNAVAILABLE: assignment (nested job may restrict)"))}
 let pid=child.id();let result=(||->R<Value>{
 let job_id=format!("{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(err)?.as_nanos());
 let name=format!("Local\\PersonalSolver-cancel-{job_id}");let event=Handle(unsafe{CreateEventW(std::ptr::null(),1,0,wide(&name).as_ptr())});if event.0.is_null(){return Err(fail("SAFETY_GUARD_UNAVAILABLE: cancel event"))}
 let active=active_path()?;let _active=Active(active.clone());let tmp=active.with_extension("tmp");write(&tmp,&json!({"job_id":job_id,"event":name,"operation":v["operation"],"worker_pid":pid}))?;if active.exists(){fs::remove_file(&active).map_err(err)?;}fs::rename(&tmp,&active).map_err(err)?;
let mut stdin=child.stdin.take().ok_or("worker stdin")?;serde_json::to_writer(&mut stdin,v).map_err(err)?;drop(stdin);
 let limit=if v["operation"]=="solve_spot"{v["input"]["settings"]["time_limit_s"].as_f64().unwrap_or(300.).clamp(0.001,3600.)+60.}else{120.};let t=Instant::now();
 loop{if let Some(status)=child.try_wait().map_err(err)?{if !status.success(){return Err(fail("WORKER_CRASH: nonzero exit (possible memory limit)"))}return read(&report)}if cancel.is_some_and(|c|c.load(Ordering::Acquire))||unsafe{WaitForSingleObject(event.0,0)}==0{return Err(fail("CANCELLED"))}if t.elapsed()>Duration::from_secs_f64(limit){return Err(fail("TIME_LIMIT_REACHED: hard watchdog"))}if available()?<64*MIB{return Err(fail("MEMORY_PRESSURE"))}std::thread::sleep(Duration::from_millis(50));}
 })();if result.is_err(){let _=child.kill();let _=child.wait();}let _=fs::remove_file(report);let _=fs::remove_dir_all(p.join(format!(".pending-{pid}")));result
}
fn main(){let args:Vec<String>=std::env::args().collect();if args.get(1).map(String::as_str)==Some("--mcp"){if let Err(e)=mcp(){eprintln!("MCP transport: {e}");std::process::exit(1)}return;}let result=match args.get(1).map(String::as_str){Some("--worker")=>{let mut s=String::new();match io::stdin().take(16*MIB).read_to_string(&mut s){Ok(_)=>serde_json::from_str::<Value>(&s).map_err(err).and_then(|v|worker(&v,args.get(2).and_then(|s|s.parse().ok()).unwrap_or(0))),Err(e)=>Err(err(e))}},Some("--cli")=>args.get(2).ok_or_else(||fail("INVALID_INPUT: request path")).and_then(|p|read(Path::new(p))).and_then(|v|supervise(&v)),_=>Err(fail("usage: personal-solver --cli request.json"))};let v=output(result);println!("{}",serde_json::to_string_pretty(&v).unwrap());if v["status"]=="ERROR"&&args.get(1).map(String::as_str)!=Some("--worker"){std::process::exit(1)}}

const MCP_VERSION:&str="0.2.0";
struct McpJob{ id:String,cancel:Arc<AtomicBool>,result:Arc<Mutex<Option<Value>>>,thread:Option<std::thread::JoinHandle<()>> }
impl McpJob {
 fn snapshot(&self)->R<Value>{let r=self.result.lock().map_err(err)?;Ok(match &*r{Some(v)=>json!({"job_id":self.id,"status":if v["status"]=="ERROR"{if v["error"]=="CANCELLED"{"CANCELLED"}else{"ERROR"}}else{"COMPLETED"},"result":v}),None=>json!({"job_id":self.id,"status":if self.cancel.load(Ordering::Acquire){"CANCEL_REQUESTED"}else{"RUNNING"}})})}
 fn running(&self)->bool{self.result.lock().map(|x|x.is_none()).unwrap_or(false)}
}
fn tool_defs()->Value{
 let sizes=json!({"type":"object","required":["bet","raise"],"properties":{"bet":{"type":"array","items":{"type":"string"},"maxItems":8},"raise":{"type":"array","items":{"type":"string"},"maxItems":8}},"additionalProperties":false});
 let street=json!({"type":"object","required":["oop","ip"],"properties":{"oop":sizes,"ip":sizes,"donk":{"type":["array","null"],"items":{"type":"string"}}}});
 json!([
 {"name":"solve_spot","description":"Offline study only. Solve a heads-up NLHE turn/river spot using explicit weighted conditional ranges, BB and bet tree. Starts an asynchronous local job. Poll manage_solutions job_status with job_id; never invent strategy. Cache reused if exact input matches.","inputSchema":{"type":"object","required":["schema_version","street","board","starting_pot_bb","effective_stack_bb","ranges","range_source","rake","tree","settings"],"properties":{"schema_version":{"const":"1.0","type":"string"},"street":{"enum":["turn","river"],"type":"string"},"board":{"type":"array","minItems":4,"maxItems":5,"uniqueItems":true,"items":{"type":"string","pattern":"^[2-9TJQKA][cdhs]$"}},"starting_pot_bb":{"type":"number","exclusiveMinimum":0},"effective_stack_bb":{"type":"number","exclusiveMinimum":0},"ranges":{"type":"object","required":["oop","ip"],"properties":{"oop":{"type":"string"},"ip":{"type":"string"}}},"range_source":{"type":"string","enum":["benchmark","reference_solver","assumed","manual"]},"rake":{"type":"object","required":["rate","cap_bb"],"properties":{"rate":{"type":"number","minimum":0,"maximum":1},"cap_bb":{"type":"number","minimum":0}}},"tree":{"type":"object","required":["river","add_allin_threshold","force_allin_threshold","merging_threshold"],"properties":{"turn":street,"river":street,"add_allin_threshold":{"type":"number","minimum":0},"force_allin_threshold":{"type":"number","minimum":0},"merging_threshold":{"type":"number","minimum":0}}},"settings":{"type":"object","required":["compression","target_pct_pot","max_iterations","time_limit_s"],"properties":{"compression":{"type":"boolean"},"target_pct_pot":{"type":"number","exclusiveMinimum":0},"max_iterations":{"type":"integer","minimum":1,"maximum":100000},"time_limit_s":{"type":"number","minimum":0.001,"maximum":3600}}}}}},
 {"name":"query_solution","description":"Read an existing native solution without solving again. Root node_path=[]; follow exact available_actions; turn check-check river example [\"Check\",\"Check\",\"river:Ah\"]. Action sizes are engine chips (100=1bb); EV BB fold-zero; frequencies and equity 0..1. Optional combo filter (e.g. AQs or AhQh), pagination.","inputSchema":{"type":"object","required":["solution_id","node_path"],"properties":{"solution_id":{"type":"string","pattern":"^[0-9a-f]{64}$"},"node_path":{"type":"array","items":{"type":"string"},"maxItems":128},"combo":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}}}},
 {"name":"manage_solutions","description":"List/inspect cached solutions; job_status polls asynchronous solve/query and job_cancel requests cancellation by job_id. status/cancel refer to shared CLI worker. Export to a new directory or delete only with explicit user authorization and confirm=true.","inputSchema":{"type":"object","required":["action"],"properties":{"action":{"type":"string","enum":["list","inspect","export","delete","status","cancel","job_status","job_cancel"]},"solution_id":{"type":"string"},"destination":{"type":"string"},"confirm":{"type":"boolean"},"job_id":{"type":"string"}}}}
 ])
}
fn launch_job(jobs:&mut Vec<McpJob>,operation:&str,args:&Value)->R<Value>{
 if jobs.iter().any(|j|j.running()){return Err(fail("BUSY: active MCP job; poll manage_solutions"))}
 while jobs.len()>=8{jobs.remove(0);}
 let id=format!("mcp-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(err)?.as_nanos());
 let cancel=Arc::new(AtomicBool::new(false));let result=Arc::new(Mutex::new(None));let c=cancel.clone();let r=result.clone();let req=json!({"operation":operation,"input":args});
 let thread=std::thread::spawn(move||{let v=std::panic::catch_unwind(||output(supervise_cancel(&req,Some(&c)))).unwrap_or_else(|_|json!({"status":"ERROR","error":"WORKER_CRASH: supervisor panic"}));if let Ok(mut slot)=r.lock(){*slot=Some(v);}});
 jobs.push(McpJob{id:id.clone(),cancel,result,thread:Some(thread)});
 Ok(json!({"job_id":id,"status":"RUNNING","poll":"manage_solutions(action=job_status, job_id)"}))
}
fn mcp_call(jobs:&mut Vec<McpJob>,name:&str,args:&Value)->R<Value>{
 if !args.is_object(){return Err(fail("INVALID_INPUT: arguments must be object"))}
 match name{
 "solve_spot"=>{resolve(args)?;launch_job(jobs,name,args)},
 "query_solution"=>{valid_id(text(&args["solution_id"])?)?;if !args["node_path"].is_array(){return Err(fail("INVALID_INPUT: node_path"))} // async loading avoids protocol timeout on large binary
 launch_job(jobs,name,args)},
 "manage_solutions"=>{let a=text(&args["action"])?;match a{
 "job_status"|"job_cancel"=>{let id=text(&args["job_id"])?;let j=jobs.iter().find(|j|j.id==id).ok_or("JOB_NOT_FOUND")?;if a=="job_cancel"&&j.running(){j.cancel.store(true,Ordering::Release);}j.snapshot()},
 "status"|"cancel"=>supervise(&json!({"operation":name,"input":args})),
 "list"|"inspect"|"export"|"delete"=>{if (a=="export"||a=="delete")&&args["confirm"]!=true{return Err(fail("INVALID_INPUT: explicit confirm=true required"))}supervise(&json!({"operation":name,"input":args}))},
 _=>Err(fail("INVALID_INPUT: manage action"))}},
 _=>Err(fail("UNKNOWN_TOOL"))
 }
}
fn rpc_error(id:Value,code:i32,message:&str)->Value{json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})}
fn rpc_result(id:Value,r:Value)->Value{json!({"jsonrpc":"2.0","id":id,"result":r})}
fn rpc_write(w:&mut impl Write,v:&Value)->R<()>{serde_json::to_writer(&mut *w,v).map_err(err)?;w.write_all(b"\n").map_err(err)?;w.flush().map_err(err)}
fn mcp()->R<()>{
 let mut jobs:Vec<McpJob>=Vec::new();let stdin=io::stdin();let mut input=stdin.lock();let stdout=io::stdout();let mut out=stdout.lock();let mut initialized=false;let mut line=Vec::new();
 let transport=(||->R<()>{loop{
 line.clear();let n=(&mut input).take(1024*1024+1).read_until(b'\n',&mut line).map_err(err)?;if n==0{break}if n>1024*1024{return Err(fail("request line too large"))}
 let v:Value=match serde_json::from_slice(&line){Ok(v)=>v,Err(_)=>{rpc_write(&mut out,&rpc_error(Value::Null,-32700,"Parse error"))?;continue}};
 if !v.is_object()||v["jsonrpc"]!="2.0"||!v["method"].is_string(){rpc_write(&mut out,&rpc_error(v["id"].clone(),-32600,"Invalid Request"))?;continue}
 let method=v["method"].as_str().unwrap();let id=v["id"].clone();let params=&v["params"];if v.get("id").is_none(){if method=="notifications/initialized"{initialized=true;}continue}
 let response=match method{
 "initialize"=>{let requested=params["protocolVersion"].as_str().unwrap_or("");let version=if ["2024-11-05","2025-03-26","2025-06-18","2025-11-25"].contains(&requested){requested}else{"2025-11-25"};rpc_result(id,json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"personal-solver","version":MCP_VERSION},"instructions":"Local offline poker study only. solve_spot and query_solution return job_id; poll manage_solutions job_status until completed. Never fabricate output; no real-time play assistance."}))},
 "ping"=>rpc_result(id,json!({})),
 _ if !initialized=>rpc_error(id,-32002,"Server not initialized"),
 "tools/list"=>rpc_result(id,json!({"tools":tool_defs()})),
 "tools/call"=>{let name=params["name"].as_str().unwrap_or("");if !["solve_spot","query_solution","manage_solutions"].contains(&name){rpc_error(id,-32602,"Unknown tool")}else{let empty=json!({});let a=params.get("arguments").unwrap_or(&empty);let result=output(mcp_call(&mut jobs,name,a));let is_error=result["status"]=="ERROR"||result["status"]=="CANCELLED";rpc_result(id,json!({"content":[{"type":"text","text":serde_json::to_string(&result).map_err(err)?}],"isError":is_error}))}},
 _=>rpc_error(id,-32601,"Method not found")};
 rpc_write(&mut out,&response)?;
 }Ok(())})();
 for j in &jobs{j.cancel.store(true,Ordering::Release);}
 for mut j in jobs{if let Some(t)=j.thread.take(){let _=t.join();}}
 transport
}
