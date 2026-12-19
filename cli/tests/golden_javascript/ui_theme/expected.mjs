const $k0=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
const $k1=[1200n,'lay-col'];
const $k2=[6200n,'bg-t_app_bg'];
const $k3=[6400n,'fg-t_app_fg'];
const $k4=[$k1,$k2,$k3];
const $k5=[$k4];
const $k6=[5,$k5];
const $k7=[$k6];
const $k8=[0,false];
const $k9=[1200n,'lay-row'];
const $k10=[4200n,'px-r0_5'];
const $k11=[7400n,'r-6'];
const $k12=[6200n,'bg-t_cardlib_surface'];
const $k13=[6400n,'fg-t_cardlib_onSurface'];
const $k14=[6205n,'hover_bg-t_cardlib_danger'];
const $k15=[$k9,$k10,$k11,$k12,$k13,$k14];
const $k16=[$k15];
const $k17=[5,$k16];
const $k18=[$k17];
const $k19=[0,220n,38n,38n];
const $k20=[0,24n,24n,27n];
const $k21=[0,240n,240n,245n];
const $k22=[0,255n,255n,255n];
$ui_sheet='*,*::before,*::after{box-sizing:border-box}\n*,*::before,*::after{border-width:0}\n*{overflow-wrap:break-word}\n:where(body){margin:0}\n:where(div,nav,main,header,footer,aside,article,search,ul,li,hr,form,a,button){display:flex;flex-direction:column}\n:where(h1,h2,h3,h4,h5,h6){font-size:inherit;font-weight:inherit;margin:0}\n:where(button){appearance:none;background:none;border:0;padding:0;font:inherit;color:inherit;text-align:start}\n.lay-col{display:flex;flex-direction:column}\n.lay-row{display:flex;flex-direction:row}\n.px-r0_5{padding-inline:0.5rem}\n.bg-t_app_bg{background-color:var(--app-bg)}\n.bg-t_cardlib_surface{background-color:var(--cardlib-surface)}\n.hover_bg-t_cardlib_danger:hover{background-color:var(--cardlib-danger)}\n.fg-t_app_fg{color:var(--app-fg)}\n.fg-t_cardlib_onSurface{color:var(--cardlib-onSurface)}\n.r-6{border-radius:6px}\n';
$ui_theme_hook=$ui_theme_install;
function __cmd_x_main_buri$main(){
  const ctx_1=[$k0[0],$k0[1],$k0[11],$k0[10]];
  const dark_2=[$host_HostUi_signal(ctx_1[3],false)];
  const self_7=$host_HostStdout_println(ctx_1[1],'mounted');
  let $t1;
  if(self_7[0]===0){
    $t1=0;
  }else if(self_7[0]===1){
    $t1=0;
  }else{
    $abort('no arm matched');
  }
  const $t4=__cmd_x_main_buri$counter$npfqdy(ctx_1,'clicks');
  const bindings_11=[[__cmd_x_main_buri$Card_color(0),__cmd_x_main_buri$cardTheme(0)],[__cmd_x_main_buri$Card_color(1),__cmd_x_main_buri$cardTheme(1)],[__cmd_x_main_buri$Card_color(2),__cmd_x_main_buri$cardTheme(2)]];
  const whenTrue_13=__cmd_x_main_buri$appThemed(__cmd_x_main_buri$night);
  const whenFalse_14=__cmd_x_main_buri$appThemed(__cmd_x_main_buri$day);
  return $ui_node_mount(ctx_1,$t4,[[[0,bindings_11]],[[1,[1,dark_2],[whenTrue_13],[whenFalse_14]]]]);
}
function __cmd_x_main_buri$counter$npfqdy(ctx_0,label_1){
  const count_2=[$host_HostUi_signal(ctx_0[3],0n)];
  const config_10=[[0,label_1],[],void 0,c_3=>$host_HostUi_write(c_3[3],count_2[0],(n_4=>$ovI64(n_4+1n))($host_HostUi_read(c_3[3],count_2[0]))),void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0];
  const events_11=ui_node$listen$npfqdy(config_10[10],config_10[11],config_10[12],config_10[13],config_10[14],config_10[15],config_10[16],config_10[17],config_10[18],config_10[19],config_10[20]);
  const focus_12=[config_10[8],config_10[9]];
  let $t1;
  const $t2=config_10[4];
  if($t2!==void 0&&$t2===1){
    $t1=[[14,config_10[0],$fromShared(config_10,config_10[1]),config_10[5],focus_12,events_11]];
  }else{
    const $t5=config_10[0];
    const $t6=$fromShared(config_10,config_10[1]);
    const children_13=$fromShared(config_10,config_10[2]);
    let $t3;
    if(children_13!==void 0){
      $t3=children_13;
    }else if(children_13===void 0){
      $t3=[];
    }else{
      $abort('no arm matched');
    }
    let $t7;
    const $t8=config_10[3];
    if($t8!==void 0){
      $t7=(c_17,_event_18)=>$t8(c_17);
    }else if($t8===void 0){
      $t7=(_c_19,_event_20)=>0;
    }else{
      $abort('no arm matched');
    }
    const $t11=config_10[5];
    let $t9;
    const $t10=config_10[6];
    if($t10!==void 0){
      $t9=$t10;
    }else if($t10===void 0){
      $t9=$k8;
    }else{
      $abort('no arm matched');
    }
    let $t12;
    const $t13=config_10[7];
    if($t13!==void 0){
      $t12=$t13;
    }else if($t13===void 0){
      $t12=$k8;
    }else{
      $abort('no arm matched');
    }
    $t1=[[5,$t5,$t6,$t3,$t7,$t11,$t9,$t12,focus_12,events_11]];
  }
  const count_26=[1,count_2];
  return ui_node$stack$npfqdy([$k7,[$t1,ui_node$stack$npfqdy([$k18,[ui_node$text$npfqdy([[0,label_1],void 0,void 0]),ui_node$text$npfqdy([[2,c_27=>{
    let $t14;
    if(count_26[0]===0){
      $t14=count_26[1];
    }else if(count_26[0]===1){
      $t14=$effect_Scope_read(c_27,count_26[1][0]);
    }else if(count_26[0]===2){
      $t14=count_26[1](c_27);
    }else{
      $abort('no arm matched');
    }
    return String($t14);
  }],void 0,void 0])],void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0])],void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0]);
}
function __cmd_x_main_buri$cardTheme(t_0){
  switch(t_0){
    case 0:
      {
        return __cmd_x_main_buri$App_color(0);
      }
    case 1:
      {
        return __cmd_x_main_buri$App_color(1);
      }
    case 2:
      {
        return $k19;
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function __cmd_x_main_buri$night(t_0){
  if(t_0===0){
    return $k20;
  }else if(t_0===1){
    return $k21;
  }else{
    $abort('no arm matched');
  }
}
function __cmd_x_main_buri$appThemed(f_0){
  const bindings_1=[[__cmd_x_main_buri$App_color(0),f_0(0)],[__cmd_x_main_buri$App_color(1),f_0(1)]];
  return [[0,bindings_1]];
}
function __cmd_x_main_buri$day(t_0){
  if(t_0===0){
    return $k22;
  }else if(t_0===1){
    return $k20;
  }else{
    $abort('no arm matched');
  }
}
function __cmd_x_main_buri$App_color(self_0){
  if(self_0===0){
    return [2,['app','bg']];
  }else if(self_0===1){
    return [2,['app','fg']];
  }else{
    $abort('no arm matched');
  }
}
function __cmd_x_main_buri$Card_color(self_0){
  switch(self_0){
    case 0:
      {
        return [2,['cardlib','surface']];
      }
    case 1:
      {
        return [2,['cardlib','onSurface']];
      }
    case 2:
      {
        return [2,['cardlib','danger']];
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function ui_node$stack$npfqdy(config_0){
  const events_1=ui_node$listen$npfqdy(config_0[8],config_0[9],config_0[10],config_0[11],config_0[12],config_0[13],config_0[14],config_0[15],config_0[16],config_0[17],config_0[18]);
  let $t1;
  const $t2=config_0[4];
  if($t2!==void 0){
    $t1=$t2;
  }else if($t2===void 0){
    $t1=$k8;
  }else{
    $abort('no arm matched');
  }
  const current_2=$t1;
  const focus_3=[config_0[6],config_0[7]];
  const $t3=config_0[2];
  if($t3!==void 0){
    return [[4,$t3,$share(config_0[0]),$share(config_0[1]),current_2,config_0[3],focus_3,events_1]];
  }else if($t3===void 0){
    let $t4;
    const $t5=config_0[5];
    if($t5!==void 0){
      $t4=$t5;
    }else if($t5===void 0){
      $t4=false;
    }else{
      $abort('no arm matched');
    }
    const decorative_6=$t4;
    return [[3,$fromShared(config_0,config_0[0]),$fromShared(config_0,config_0[1]),current_2,decorative_6,focus_3,events_1]];
  }else{
    $abort('no arm matched');
  }
}
function ui_node$listen$npfqdy(onHover_0,onFocus_1,onScroll_2,onKey_3,onPressOutside_4,onPointerDown_5,onPointerMove_6,onPointerUp_7,onResize_8,onVisible_9,measure_10){
  return [onHover_0,onFocus_1,onScroll_2,onKey_3,onPressOutside_4,onPointerDown_5,onPointerMove_6,onPointerUp_7,onResize_8,onVisible_9,measure_10];
}
function ui_node$text$npfqdy(config_0){
  const $t1=config_0[1];
  if($t1!==void 0){
    const styles_2=$fromShared(config_0,config_0[2]);
    let $t2;
    if(styles_2!==void 0){
      $t2=styles_2;
    }else if(styles_2===void 0){
      $t2=[];
    }else{
      $abort('no arm matched');
    }
    return [[2,$t1,$t2,config_0[0]]];
  }else if($t1===void 0){
    return [[1,config_0[0]]];
  }else{
    $abort('no arm matched');
  }
}
const $buri$program={main:async ()=>{
  const $r=await __cmd_x_main_buri$main();
  $host.flush();
  return void $crossThrow($r);
}};
const $buri$ui={signal:(v)=>$host_HostUi_signal(null,v),write:(id,v)=>{$host_HostUi_write(null,id,v)}};
var $buri$host;
const $buri$platform = await (async () => {
$buri$host = () => ({ HostLocation: HostLocation, IndexedDb: IndexedDb, SystemClipboard: SystemClipboard, LocalClock: LocalClock });
// web's entry adapter. It starts the page's `main` when the module loads,
// implements `HostLocation`, the address bar, over the browser's own
// `location` and `history`, `IndexedDb`, under `HostStorage`, over
// `indexedDB`, and `SystemClipboard`, under `HostClipboard`, over
// `navigator.clipboard`.
//
// A JavaScript host that is not a browser has neither, so each is asked for
// before it is used: the page still runs to its first paint under bun, at `/`,
// with nowhere to push an address.
const { main } = $buri$program;
const { signal, write } = $buri$ui;

// The signal holding the path, made on first ask so a page that never routes
// registers nothing, and written from `popstate`, which is what the browser
// fires when the reader goes back or forward.
let address;

function current() {
  if (typeof location === "undefined" || location === null) return "/";
  return location.pathname || "/";
}

function hasHistory() {
  return typeof history !== "undefined" && history !== null;
}

// The window's scroll offset, made on first ask like `address`, from where the
// window is, so a position the browser restored is there, and written on every
// `scroll`.
let offset;

function scrolled() {
  return typeof scrollX === "number" ? [scrollX, scrollY] : [0, 0];
}

// The window scrolled to `x` and `y`, instantly whatever the page's
// `scroll-behavior` says.
function scroll(x, y) {
  if (typeof scrollTo === "function") scrollTo({ left: x, top: y, behavior: "instant" });
}

// `ui/web`'s `navigate` and `replace` call `push` or `replace` and then write
// the signal themselves, so the graph and the address bar move together
// however the address was reached. `back` leaves the write to `popstate`.
//
// `push` opens the new entry at the top, as a document load does. The browser
// keeps the scroll of the entry left, and Back and Forward restore it.
const HostLocation = {
  path: (self) => {
    if (address === undefined) {
      address = signal(current());
      if (typeof addEventListener === "function") {
        addEventListener("popstate", () => write(address, current()));
      }
    }
    return address;
  },
  push: (self, path) => {
    if (hasHistory()) history.pushState({}, "", path);
    scroll(0, 0);
  },
  replace: (self, path) => {
    if (hasHistory()) history.replaceState({}, "", path);
  },
  back: (self) => {
    if (hasHistory()) history.back();
  },
  scrollTo: (self, x, y) => scroll(x, y),
  scrollOffset: (self) => {
    if (offset === undefined) {
      offset = signal(scrolled());
      if (typeof addEventListener === "function") {
        addEventListener("scroll", () => write(offset, scrolled()));
      }
    }
    return offset;
  },
  baseUrl: (self) => globalThis.document?.baseURI ?? "http://localhost/",
};

// `SystemClipboard`, behind `HostClipboard`. `writeText` is called before
// anything waits, inside the press that asked, as a browser requires.
const SystemClipboard = {
  writeText: async (self, text) => {
    const clipboard = globalThis.navigator?.clipboard;
    if (typeof clipboard?.writeText !== "function") throw new Error("unsupported");
    try {
      await clipboard.writeText(text);
    } catch {
      throw new Error("denied");
    }
  },
};

// `LocalClock`, behind `HostTimeZone`: minutes ahead of UTC at an instant,
// by the browser's own time zone rules.
const LocalClock = {
  offsetMinutes: (self, millis) => BigInt(-new Date(Number(millis)).getTimezoneOffset()),
};

// `IndexedDb`, the store behind `HostStorage`: one object store, `values`, in
// a database named `buri`. Every method answers a promise, which the program
// awaits, and a failure throws the browser's reason. A full quota throws
// exactly `QuotaExceededError`, which `platform.buri` tells apart from a refusal.
let opened;

function database() {
  opened ??= new Promise((resolve, reject) => {
    if (typeof indexedDB === "undefined" || indexedDB === null) {
      throw new Error("this browser has no IndexedDB");
    }
    const request = indexedDB.open("buri", 1);
    request.onupgradeneeded = () => request.result.createObjectStore("values");
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  return opened;
}

function reason(e) {
  if (e && e.name === "QuotaExceededError") return new Error("QuotaExceededError");
  return new Error((e && (e.message || e.name)) || String(e));
}

// One request in a transaction of its own, answering its result once the
// transaction commits: a quota is only enforced at the commit.
async function transact(mode, act) {
  try {
    const db = await database();
    return await new Promise((resolve, reject) => {
      const tx = db.transaction("values", mode);
      const request = act(tx.objectStore("values"));
      tx.oncomplete = () => resolve(request.result);
      tx.onabort = () => reject(request.error ?? tx.error);
    });
  } catch (e) {
    throw reason(e);
  }
}

// The keys starting with `prefix`: from `prefix` up to the first string past
// every one of them, or every key for an empty prefix.
function startingWith(prefix) {
  for (let i = prefix.length - 1; i >= 0; i--) {
    const c = prefix.charCodeAt(i);
    if (c < 0xffff) {
      return IDBKeyRange.bound(prefix, prefix.slice(0, i) + String.fromCharCode(c + 1), false, true);
    }
  }
  return undefined;
}

const IndexedDb = {
  get: async (self, key) => transact("readonly", (store) => store.get(key)),
  put: async (self, key, value) => transact("readwrite", (store) => store.put(value, key)),
  delete: async (self, key) => transact("readwrite", (store) => store.delete(key)),
  keys: async (self, prefix) => transact("readonly", (store) => store.getAllKeys(startingWith(prefix))),
};

// `.Err(msg)` arrives as a thrown `Error`, and the message goes to the console.
// Under a host with a process, such as bun, the process exits 1. An abort, or
// running out of stack, says `abort: ` first and exits 70, as on every backend.
await main().catch((e) => {
  const stack = e instanceof RangeError && /call stack|recursion/i.test(e.message);
  const abort = stack || (e && e.$buri === true);
  const message = stack ? "stack exhausted" : e && e.message ? e.message : String(e);
  console.error((abort ? "abort: " : "") + message);
  if (typeof process !== "undefined") process.exitCode = abort ? 70 : 1;
});
return { "HostLocation": HostLocation, "SystemClipboard": SystemClipboard, "LocalClock": LocalClock, "IndexedDb": IndexedDb };
})();
