const $k0=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
const $k1=[0,0];
function __cmd_x_main_buri$main(){
  const ctx_1=[$k0[0],$k0[1]];
  const text_3=$f64(__cmd_x_main_buri$scaled(2.25))+' '+$f64(__cmd_x_main_buri$scaled(-123))+' '+$f64(__cmd_x_main_buri$scaled(1e21));
  const self_4=$host_HostStdout_println(ctx_1[1],text_3);
  let $t1;
  if(self_4[0]===0){
    $t1=0;
  }else if(self_4[0]===1){
    $t1=0;
  }else{
    $abort('no arm matched');
  }
  const text_8=String(__cmd_x_main_buri$shifted(9))+' '+String(__cmd_x_main_buri$shifted(-7));
  const self_9=$host_HostStdout_println(ctx_1[1],text_8);
  let $t3;
  if(self_9[0]===0){
    $t3=0;
  }else if(self_9[0]===1){
    $t3=0;
  }else{
    $abort('no arm matched');
  }
  return $k1;
}
function __cmd_x_main_buri$scaled(x_0){
  return x_0*1e3+7-.5;
}
function __cmd_x_main_buri$shifted(a_0){
  return $ovI32($ovI32($ovI32(a_0*250,'cmd/x/main.buri:13:5')+13,'cmd/x/main.buri:13:5')-1e5,'cmd/x/main.buri:13:5');
}
