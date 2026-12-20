const $k0=[1n,2n];
const $k1=[1,3n,4n];
const $k2=[0];
const $k3=[0,0];
const $k4=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
const $k5=[2,']'];
const $k6=[2,'}'];
const $k7=['"'];
const $k8=[2,','];
const $k9=[2,':'];
const $D0=[];
const $D1=[];
const $D2=[];
const $D3=[];
const $D4=[];
const $D5=[];
$D0.push(3,'Result',[['Ok',false,['0'],[$D1]],['Err',false,['0'],[$D3]]],false);
$D1.push(2,'Point',true,['x','y'],[$D2,$D2]);
$D2.push(0,'I','I64');
$D3.push(3,'DecodeError',[['Missing',true,['path'],[$D4]],['WrongType',true,['path','wanted','found'],[$D4,$D4,$D4]],['UnknownVariant',true,['path','tag'],[$D4,$D4]]],false);
$D4.push(0,'s');
$D5.push(3,'Shape',[['Empty',false,[],[]],['Rect',true,['width','height'],[$D2,$D2]]],false);
function $eqD0(a,b){
  if(a===b){
    return true;
  }
  if(a[0]!==b[0]){
    return false;
  }
  switch(a[0]){
    case 0:
      return $eqD1(a[1],b[1]);
    case 1:
      return $eqD3(a[1],b[1]);
    default:
      return false;
  }
}
function $eqD1(a,b){
  if(a===b){
    return true;
  }
  return a[0]===b[0]&&a[1]===b[1];
}
function $eqD3(a,b){
  if(a===b){
    return true;
  }
  if(a[0]!==b[0]){
    return false;
  }
  switch(a[0]){
    case 0:
      return a[1]===b[1];
    case 1:
      return a[1]===b[1]&&a[2]===b[2]&&a[3]===b[3];
    case 2:
      return a[1]===b[1]&&a[2]===b[2];
    default:
      return false;
  }
}
function __cmd_x_main_buri$main$withHost(host_0){
  const ctx_1=[host_0[0],host_0[1]];
  const text_8=core_json$stringify$htol58(0,$json_of($k0,$D1));
  const self_9=$host_HostStdout_println(ctx_1[1],text_8);
  let $t1;
  if(self_9[0]===0){
    $t1=0;
  }else if(self_9[0]===1){
    $t1=0;
  }else{
    $abort('no arm matched');
  }
  const text_15=core_json$stringify$htol58(0,$json_of($k1,$D5));
  const self_16=$host_HostStdout_println(ctx_1[1],text_15);
  let $t3;
  if(self_16[0]===0){
    $t3=0;
  }else if(self_16[0]===1){
    $t3=0;
  }else{
    $abort('no arm matched');
  }
  const text_22=core_json$stringify$htol58(0,$json_of($k2,$D5));
  const self_23=$host_HostStdout_println(ctx_1[1],text_22);
  let $t5;
  if(self_23[0]===0){
    $t5=0;
  }else if(self_23[0]===1){
    $t5=0;
  }else{
    $abort('no arm matched');
  }
  const back_4=$json_decode($json_of($k0,$D1),$D1);
  const text_29=$str($eqD0(back_4,[0,$k0]));
  const self_30=$host_HostStdout_println(ctx_1[1],text_29);
  let $t7;
  if(self_30[0]===0){
    $t7=0;
  }else if(self_30[0]===1){
    $t7=0;
  }else{
    $abort('no arm matched');
  }
  return $k3;
}
function __cmd_x_main_buri$main(){
  return __cmd_x_main_buri$main$withHost($k4);
}
function core_json$stringify$htol58(ctx_0,value_1){
  return core_json$compact$htol58(ctx_0,'',[1,value_1,$k2],(_c_2,entries_3)=>entries_3);
}
function core_json$compact$htol58(ctx_0,out_1,todo_2,order_3){
  while(true){
    const $t1=todo_2;
    if($t1[0]===0){
      return out_1;
    }else if($t1[0]===1){
      const v_4=$t1[1];
      const rest_5=$t1[2];
      $share(v_4);
      $share(rest_5);
      switch(v_4[0]){
        case 4:
          {
            const items_6=v_4[1];
            $fromShared(v_4,items_6);
            const then_7=core_json$elements(items_6,$list_length(items_6),[1,$k5,rest_5]);
            out_1=$str_concat(out_1,ctx_0,'[');
            todo_2=then_7;
            continue;
          }
        case 5:
          {
            const entries_8=v_4[1];
            $fromShared(v_4,entries_8);
            const members_9=order_3(ctx_0,entries_8);
            const then_10=core_json$keyed(members_9,$list_length(members_9),[1,$k6,rest_5]);
            out_1=$str_concat(out_1,ctx_0,'{');
            todo_2=then_10;
            continue;
          }
        case 0:
          {
            out_1=$str_concat(out_1,ctx_0,'null');
            todo_2=rest_5;
            continue;
          }
        case 1:
          {
            out_1=$str_concat(out_1,ctx_0,v_4[1]?'true':'false');
            todo_2=rest_5;
            continue;
          }
        case 2:
          {
            out_1=$str_concat(out_1,ctx_0,v_4[1]);
            todo_2=rest_5;
            continue;
          }
        case 3:
          {
            out_1=$str_concat(out_1,ctx_0,$list_join($list_push(core_json$quoted$htol58(ctx_0,v_4[1],0n,0n,$k7),ctx_0,'"'),ctx_0,''));
            todo_2=rest_5;
            continue;
          }
        default:
          {
            $abort('no arm matched');
          }
          break;
      }
    }else{
      $abort('no arm matched');
    }
  }
}
function core_json$elements(items_0,n_1,rest_2){
  while(true){
    const $t1=$list_getFlat(items_0,$ovI64(n_1-1n));
    if($t1===void 0){
      return rest_2;
    }else if($t1!==void 0){
      const more_4=[1,$share($t1),rest_2];
      const $t2=$ovI64(n_1-1n);
      rest_2=n_1===1n?more_4:[1,$k8,more_4];
      n_1=$t2;
      continue;
    }else{
      $abort('no arm matched');
    }
  }
}
function core_json$keyed(entries_0,n_1,rest_2){
  while(true){
    const $t1=$list_getFlat(entries_0,$ovI64(n_1-1n));
    if($t1===void 0){
      return rest_2;
    }else if($t1!==void 0){
      const $t2=$share($t1);
      const key_4=$t2[0];
      const item_5=$t2[1];
      $fromShared($t2,item_5);
      const more_6=[1,[3,key_4],[1,$k9,[1,item_5,rest_2]]];
      const $t3=$ovI64(n_1-1n);
      rest_2=n_1===1n?more_6:[1,$k8,more_6];
      n_1=$t3;
      continue;
    }else{
      $abort('no arm matched');
    }
  }
}
function core_json$quoted$htol58(ctx_0,text_1,start_2,at_3,pieces_4){
  while(true){
    const $t1=$str_charAt(text_1,at_3);
    if($t1===void 0){
      return $list_push(pieces_4,ctx_0,$str_slice(text_1,start_2,at_3));
    }else if($t1!==void 0){
      const c_5=$t1;
      if(c_5==='"'||c_5==='\\'||BigInt($character_toU32(c_5))<32n){
        const run_6=$list_push(pieces_4,ctx_0,$str_slice(text_1,start_2,at_3));
        const $t7=$ovI64(at_3+1n);
        const $t8=$ovI64(at_3+1n);
        const ctx_7=ctx_0;
        const c_8=c_5;
        let $t6;
        switch(c_8){
          case '"':
            {
              $t6='\\"';
            }
            break;
          case '\\':
            {
              $t6='\\\\';
            }
            break;
          case '\n':
            {
              $t6='\\n';
            }
            break;
          case '\r':
            {
              $t6='\\r';
            }
            break;
          case '\t':
            {
              $t6='\\t';
            }
            break;
          default:
            {
              const n_9=BigInt($character_toU32(c_8));
              $t6=$str_format(ctx_7,'\\u00'+$str_slice('0123456789abcdef',n_9/16n,$ovI64(n_9/16n+1n))+$str_slice('0123456789abcdef',n_9%16n,$ovI64(n_9%16n+1n)));
            }
            break;
        }
        start_2=$t7;
        at_3=$t8;
        pieces_4=$list_push(run_6,ctx_0,$t6);
        continue;
      }else{
        at_3=$ovI64(at_3+1n);
        continue;
      }
    }else{
      $abort('no arm matched');
    }
  }
}
