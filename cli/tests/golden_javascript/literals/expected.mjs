const $k0=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
const $k4=[2n,3n,5n,7n,11n];
const $k5=[0,0];
function __cmd_x_main_buri$main(){
  const ctx_1=[$k0[0],$k0[1]];
  const text_5=String(6n)+' '+'default';
  const self_6=$host_HostStdout_println(ctx_1[1],text_5);
  let $t1;
  if(self_6[0]===0){
    $t1=0;
  }else if(self_6[0]===1){
    $t1=0;
  }else{
    $abort('no arm matched');
  }
  const text_12=String(1n)+' '+String(3n);
  const self_13=$host_HostStdout_println(ctx_1[1],text_12);
  let $t7;
  if(self_13[0]===0){
    $t7=0;
  }else if(self_13[0]===1){
    $t7=0;
  }else{
    $abort('no arm matched');
  }
  const text_20=String(0n)+' '+String($list_length($k4))+' '+String($list_fold($k4,(acc_17,x_18)=>$ovI64(acc_17+x_18),0n));
  const self_21=$host_HostStdout_println(ctx_1[1],text_20);
  let $t9;
  if(self_21[0]===0){
    $t9=0;
  }else if(self_21[0]===1){
    $t9=0;
  }else{
    $abort('no arm matched');
  }
  return $k5;
}
