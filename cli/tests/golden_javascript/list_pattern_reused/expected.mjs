const $k0=[0,0];
const $k1=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
function __cmd_x_main_buri$main$withHost(host_0){
  const ctx_1=[host_0[0],host_0[1]];
  const xs_6=__cmd_x_main_buri$upTo$htol58(0,3n,[]);
  let $t1;
  if(xs_6.length>=1){
    const head_7=xs_6[0];
    const turned_8=$list_reverse(xs_6,0);
    const text_10=String($list_length(turned_8));
    const self_11=$host_HostStdout_println(ctx_1[1],text_10);
    let $t3;
    if(self_11[0]===0){
      $t3=0;
    }else if(self_11[0]===1){
      $t3=0;
    }else{
      $abort('no arm matched');
    }
    $t1=head_7;
  }else if(xs_6.length===0){
    $t1=0n;
  }else{
    $abort('no arm matched');
  }
  const head_2=$t1;
  const xs_15=__cmd_x_main_buri$upTo$htol58(0,3n,[]);
  let $t5;
  if(xs_15.length>=2){
    const a_16=xs_15[0];
    const b_17=xs_15[1];
    const rest_18=$list_drop(xs_15,0,1n);
    const text_20=String($list_length(rest_18));
    const self_21=$host_HostStdout_println(ctx_1[1],text_20);
    let $t7;
    if(self_21[0]===0){
      $t7=0;
    }else if(self_21[0]===1){
      $t7=0;
    }else{
      $abort('no arm matched');
    }
    $t5=$ovI64($ovI64(a_16*10n,'cmd/x/main.buri:30:13')+b_17,'cmd/x/main.buri:30:13');
  }else{
    $t5=0n;
  }
  const pair_3=$t5;
  const xs_25=__cmd_x_main_buri$upTo$htol58(0,3n,[]);
  let $t9;
  if(xs_25.length===3){
    const c_26=xs_25[2];
    const kept_27=$list_take(xs_25,0,1n);
    const text_29=String($list_length(kept_27));
    const self_30=$host_HostStdout_println(ctx_1[1],text_29);
    let $t11;
    if(self_30[0]===0){
      $t11=0;
    }else if(self_30[0]===1){
      $t11=0;
    }else{
      $abort('no arm matched');
    }
    $t9=c_26;
  }else{
    $t9=0n;
  }
  const last_4=$t9;
  const text_34=String(head_2)+' '+String(pair_3)+' '+String(last_4);
  const self_35=$host_HostStdout_println(ctx_1[1],text_34);
  let $t13;
  if(self_35[0]===0){
    $t13=0;
  }else if(self_35[0]===1){
    $t13=0;
  }else{
    $abort('no arm matched');
  }
  return $k0;
}
function __cmd_x_main_buri$main(){
  return __cmd_x_main_buri$main$withHost($k1);
}
function __cmd_x_main_buri$upTo$htol58(ctx_0,n_1,acc_2){
  while(true){
    if(n_1===0n){
      return $list_reverse(acc_2,ctx_0);
    }else{
      const $t1=$ovI64(n_1-1n,'cmd/x/main.buri:11:55');
      acc_2=$list_push(acc_2,ctx_0,n_1);
      n_1=$t1;
      continue;
    }
  }
}
