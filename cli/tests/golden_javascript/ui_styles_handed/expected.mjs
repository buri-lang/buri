const $k0=[[],[],[],[],[],[],[],[],[],[],[],[],[],[],[],[]];
const $k1=[0,8n];
const $k2=[20,$k1];
const $k3=[0,12n];
const $k4=[24,$k3];
const $k5=['p-8','p-8'];
const $k6=['w-12','w-12'];
const $k7=[$k5,$k6];
const $k8=[0,false];
const $k9=[2];
const $k10=[0n,'topstart'];
const $k11=[1n,'topend'];
const $k12=[2n,'bottomstart'];
const $k13=[3n,'bottomend'];
const $k14=[0,61n,0n,'vh','on'];
$ui_sheet='*,*::before,*::after{box-sizing:border-box}\n*,*::before,*::after{border-width:0}\n*{overflow-wrap:break-word}\n:where(body){margin:0}\n:where(div,nav,main,header,footer,aside,article,search,ul,li,hr,form,a,button){display:flex;flex-direction:column}\n.p-8{padding:8px}\n.w-12{width:12px}\n';
function __cmd_x_main_buri$main(){
  const ctx_1=[$k0[0],$k0[1],$k0[11],$k0[10]];
  const self_4=$host_HostStdout_println(ctx_1[1],'handed');
  let $t1;
  if(self_4[0]===0){
    $t1=0;
  }else if(self_4[0]===1){
    $t1=0;
  }else{
    $abort('no arm matched');
  }
  return $ui_node_mount(ctx_1,ui_node$stack$npfqdy([[],[__cmd_x_main_buri$badge$npfqdy($k2),__cmd_x_main_buri$badge$npfqdy($k4)],void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0]),[]);
}
function __cmd_x_main_buri$badge$npfqdy(look_0){
  [$alloc_newCounter()];
  return ui_node$stack$npfqdy([[ui_style_classify$classifyOne$htol58(0,look_0,$k7,false,ui_style$extracted,-1n,-1n)],[],void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0,void 0]);
}
function ui_node$stack$npfqdy(config_0){
  const events_1=[config_0[8],config_0[9],config_0[10],config_0[11],config_0[12],config_0[13],config_0[14],config_0[15],config_0[16],config_0[17],config_0[18]];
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
function ui_style$extracted(pairs_0){
  return [5,[pairs_0]];
}
function ui_style_classify$classifyOne$htol58(ctx_0,style_1,known_2,strict_3,make_4,state_5,screen_6){
  const $t1=ui_style_classify$found$htol58(ctx_0,[$share(style_1)],known_2,state_5,screen_6);
  switch($t1[0]){
    case 0:
      {
        const pairs_7=$t1[1];
        $fromShared($t1,pairs_7);
        return make_4(pairs_7);
      }
    case 1:
      {
        $ui_style_classify_unextracted(strict_3,$t1[1]);
        return ui_style_classify$within$htol58(ctx_0,style_1,known_2,strict_3,make_4,state_5,screen_6);
      }
    case 2:
      {
        return ui_style_classify$within$htol58(ctx_0,style_1,known_2,strict_3,make_4,state_5,screen_6);
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function ui_style_classify$found$htol58(ctx_0,styles_1,known_2,state_3,screen_4){
  const $t1=ui_style_classify$atomsIn$htol58(ctx_0,styles_1,state_3,screen_4,[]);
  if($t1===void 0){
    return $k9;
  }else if($t1!==void 0){
    return ui_style_classify$named$htol58(ctx_0,$list_foldCtx($t1,ctx_0,(c_6,out_7,a_8)=>{
      const $t2=$list_findIndex(out_7,o_12=>o_12[0]===a_8[0]);
      if($t2!==void 0){
        return $list_replaceAt(out_7,c_6,$t2,a_8);
      }else if($t2===void 0){
        return $list_push(out_7,c_6,a_8);
      }else{
        $abort('no arm matched');
      }
    },[]),known_2,0n,[]);
  }else{
    $abort('no arm matched');
  }
}
function ui_style_classify$within$htol58(ctx_0,style_1,known_2,strict_3,make_4,state_5,screen_6){
  switch(style_1[0]){
    case 0:
      {
        const items_7=style_1[1];
        $fromShared(style_1,items_7);
        return [0,ui_style_classify$classifyList$htol58(ctx_0,items_7,known_2,strict_3,make_4,state_5,screen_6)];
      }
    case 1:
      {
        const on_8=style_1[1];
        const items_9=style_1[2];
        $fromShared(style_1,items_9);
        return [0,ui_style_classify$classifyList$htol58(ctx_0,items_9,known_2,strict_3,make_4,ui_style_classify$stateIndex(on_8),screen_6)];
      }
    case 2:
      {
        const at_10=style_1[1];
        const items_11=style_1[2];
        $fromShared(style_1,items_11);
        let $t2;
        switch(at_10){
          case 0:
            {
              $t2=0n;
            }
            break;
          case 1:
            {
              $t2=1n;
            }
            break;
          case 2:
            {
              $t2=2n;
            }
            break;
          case 3:
            {
              $t2=3n;
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,ui_style_classify$classifyList$htol58(ctx_0,items_11,known_2,strict_3,make_4,state_5,$t2)];
      }
    case 3:
      {
        const condition_12=style_1[1];
        const then_13=style_1[2];
        const otherwise_14=style_1[3];
        $fromShared(style_1,then_13);
        $fromShared(style_1,otherwise_14);
        return [3,condition_12,ui_style_classify$classifyList$htol58(ctx_0,then_13,$share(known_2),strict_3,make_4,state_5,screen_6),ui_style_classify$classifyList$htol58(ctx_0,otherwise_14,known_2,strict_3,make_4,state_5,screen_6)];
      }
    case 4:
      {
        const build_15=style_1[1];
        return [4,scope_16=>ui_style_classify$classify(build_15(scope_16),$share(known_2),strict_3,make_4)];
      }
    default:
      {
        return style_1;
      }
  }
}
function ui_style_classify$classifyList$htol58(ctx_0,styles_1,known_2,strict_3,make_4,state_5,screen_6){
  const $t1=ui_style_classify$found$htol58(ctx_0,styles_1,known_2,state_5,screen_6);
  switch($t1[0]){
    case 0:
      {
        const pairs_7=$t1[1];
        $fromShared($t1,pairs_7);
        const $t2=$list_length(pairs_7)===0n;
        if($t2){
          return [];
        }else if(!$t2){
          return [make_4(pairs_7)];
        }else{
          $abort('no arm matched');
        }
      }
      break;
    case 1:
      {
        $ui_style_classify_unextracted(strict_3,$t1[1]);
        return $list_mapCtx(styles_1,ctx_0,(c_9,s_10)=>ui_style_classify$classifyOne$htol58(c_9,s_10,$share(known_2),strict_3,make_4,state_5,screen_6));
      }
    case 2:
      {
        return $list_mapCtx(styles_1,ctx_0,(c_11,s_12)=>ui_style_classify$classifyOne$htol58(c_11,s_12,$share(known_2),strict_3,make_4,state_5,screen_6));
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function ui_style_classify$stateIndex(state_0){
  switch(state_0){
    case 0:
      {
        return 0n;
      }
    case 1:
      {
        return 1n;
      }
    case 2:
      {
        return 2n;
      }
    case 3:
      {
        return 3n;
      }
    case 4:
      {
        return 4n;
      }
    case 5:
      {
        return 5n;
      }
    case 6:
      {
        return 6n;
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function ui_style_classify$classify(styles_0,known_1,strict_2,make_3){
  [$alloc_newCounter()];
  return ui_style_classify$classifyList$htol58(0,styles_0,known_1,strict_2,make_3,-1n,-1n);
}
function ui_style_classify$atomsIn$htol58(ctx_0,styles_1,state_2,screen_3,acc_4){
  return $list_foldCtx(styles_1,ctx_0,(c_5,sofar_6,style_7)=>{
    if(sofar_6!==void 0){
      return ((inner_8,atoms_9)=>ui_style_classify$atomsOf$htol58(inner_8,$share(style_7),state_2,screen_3,atoms_9))(c_5,sofar_6);
    }else if(sofar_6===void 0){
      return void 0;
    }else{
      $abort('no arm matched');
    }
  },acc_4);
}
function ui_style_classify$named$htol58(ctx_0,atoms_1,known_2,at_3,acc_4){
  while(true){
    const $t1=$list_getFlat(atoms_1,at_3);
    if($t1===void 0){
      return [0,acc_4];
    }else if($t1!==void 0){
      const $t2=$list_findFlat(known_2,entry_6=>entry_6[0]===$t1[1]);
      if($t2===void 0){
        return [1,$t1[1]];
      }else if($t2!==void 0){
        at_3=$ovI64(at_3+1n);
        acc_4=$list_push(acc_4,ctx_0,[$t1[0],$t2[1]]);
        continue;
      }else{
        $abort('no arm matched');
      }
    }else{
      $abort('no arm matched');
    }
  }
}
function ui_style_classify$atomsOf$htol58(ctx_0,style_1,state_2,screen_3,acc_4){
  const $t1=ui_style_classify$declared$htol58(ctx_0,style_1,state_2,screen_3);
  switch($t1[0]){
    case 1:
      {
        const items_5=$t1[1];
        const under_6=$t1[2];
        const at_7=$t1[3];
        $fromShared($t1,items_5);
        return ui_style_classify$atomsIn$htol58(ctx_0,items_5,under_6,at_7,acc_4);
      }
    case 2:
      {
        return void 0;
      }
    case 0:
      {
        const variant_8=$t1[1];
        const sub_9=$t1[2];
        const abbreviation_10=$t1[3];
        const key_11=$t1[4];
        const $t2=variant_8===15n?$list_push(acc_4,ctx_0,ui_style_classify$atom$htol58(ctx_0,15n,4n,state_2,screen_3,'pin','out')):acc_4;
        return $list_push($t2,ctx_0,ui_style_classify$atom$htol58(ctx_0,variant_8,sub_9,state_2,screen_3,abbreviation_10,key_11));
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function ui_style_classify$declared$htol58(ctx_0,style_1,state_2,screen_3){
  switch(style_1[0]){
    case 0:
      {
        const items_4=style_1[1];
        $fromShared(style_1,items_4);
        return [1,items_4,state_2,screen_3];
      }
    case 1:
      {
        const on_5=style_1[1];
        const items_6=style_1[2];
        $fromShared(style_1,items_6);
        return [1,items_6,ui_style_classify$stateIndex(on_5),screen_3];
      }
    case 2:
      {
        const at_7=style_1[1];
        const items_8=style_1[2];
        $fromShared(style_1,items_8);
        let $t2;
        switch(at_7){
          case 0:
            {
              $t2=0n;
            }
            break;
          case 1:
            {
              $t2=1n;
            }
            break;
          case 2:
            {
              $t2=2n;
            }
            break;
          case 3:
            {
              $t2=3n;
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [1,items_8,state_2,$t2];
      }
    case 6:
      {
        const layout_9=style_1[1];
        $fromShared(style_1,layout_9);
        let $t4;
        switch(layout_9[0]){
          case 0:
            {
              $t4='col';
            }
            break;
          case 1:
            {
              $t4='row';
            }
            break;
          case 2:
            {
              $t4='colrev';
            }
            break;
          case 3:
            {
              $t4='rowrev';
            }
            break;
          case 4:
            {
              const tracks_88=layout_9[1];
              $fromShared(layout_9,tracks_88);
              const columns_91=$list_join($list_mapCtx(tracks_88,ctx_0,(c_89,track_90)=>{
                if(track_90[0]===0){
                  return $str_format(c_89,$str_fromInt(c_89,track_90[1])+'fr');
                }else if(track_90[0]===1){
                  return ui_style_classify$lengthCss$htol58(c_89,track_90[1]);
                }else if(track_90[0]===2){
                  return 'auto';
                }else{
                  $abort('no arm matched');
                }
              }),ctx_0,' ');
              $t4=$str_format(ctx_0,'grid-'+$str_format(ctx_0,'#'+columns_91));
            }
            break;
          case 5:
            {
              $t4='layers';
            }
            break;
          case 6:
            {
              $t4='flow';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,6n,0n,'lay',$t4];
      }
    case 7:
      {
        return [0,7n,0n,'am',ui_style_classify$alignKey(style_1[1])];
      }
    case 8:
      {
        let $t7;
        const $t8=style_1[1];
        $t7=$t8===0?'start':$t8===1?'center':$t8===2?'end':'stretch';
        return [0,8n,0n,'ac',$t7];
      }
    case 9:
      {
        let $t9;
        const $t10=style_1[1];
        $t9=$t10===0?'start':$t10===1?'center':$t10===2?'end':'stretch';
        return [0,9n,0n,'as',$t9];
      }
    case 10:
      {
        let $t11;
        const $t12=style_1[1];
        if($t12){
          $t11='wrap';
        }else if(!$t12){
          $t11='nowrap';
        }else{
          $abort('no arm matched');
        }
        return [0,10n,0n,'wrap',$t11];
      }
    case 11:
      {
        let $t13;
        const $t14=style_1[1];
        switch($t14){
          case 0:
            {
              $t13='x';
            }
            break;
          case 1:
            {
              $t13='y';
            }
            break;
          case 2:
            {
              $t13='both';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,11n,0n,'scroll',$t13];
      }
    case 12:
      {
        return [0,12n,0n,'grow',ui_style_classify$integerKey$htol58(ctx_0,style_1[1])];
      }
    case 13:
      {
        return [0,13n,0n,'shrink',ui_style_classify$integerKey$htol58(ctx_0,style_1[1])];
      }
    case 14:
      {
        return [0,14n,0n,'span',ui_style_classify$integerKey$htol58(ctx_0,style_1[1])];
      }
    case 15:
      {
        const edge_18=style_1[1];
        const length_19=style_1[2];
        let $t15;
        switch(edge_18){
          case 0:
            {
              $t15=0n;
            }
            break;
          case 1:
            {
              $t15=1n;
            }
            break;
          case 2:
            {
              $t15=2n;
            }
            break;
          case 3:
            {
              $t15=3n;
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,15n,$t15,'pin',ui_style_classify$edgeKey$htol58(ctx_0,edge_18,length_19)];
      }
    case 16:
      {
        let $t17;
        const $t18=style_1[1];
        switch($t18){
          case 0:
            {
              $t17='flow';
            }
            break;
          case 1:
            {
              $t17='sticky';
            }
            break;
          case 2:
            {
              $t17='viewport';
            }
            break;
          case 3:
            {
              $t17='anchor';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,16n,0n,'pos',$t17];
      }
    case 17:
      {
        return [0,17n,0n,'gap',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 18:
      {
        return [0,18n,0n,'gapx',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 19:
      {
        return [0,19n,0n,'gapy',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 20:
      {
        return [0,20n,0n,'p',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 21:
      {
        return [0,21n,0n,'px',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 22:
      {
        return [0,22n,0n,'py',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 23:
      {
        const edge_27=style_1[1];
        const length_28=style_1[2];
        let $t19;
        switch(edge_27){
          case 0:
            {
              $t19=0n;
            }
            break;
          case 1:
            {
              $t19=1n;
            }
            break;
          case 2:
            {
              $t19=2n;
            }
            break;
          case 3:
            {
              $t19=3n;
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,23n,$t19,'pe',ui_style_classify$edgeKey$htol58(ctx_0,edge_27,length_28)];
      }
    case 24:
      {
        return [0,24n,0n,'w',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 25:
      {
        return [0,25n,0n,'h',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 26:
      {
        return [0,26n,0n,'minw',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 27:
      {
        return [0,27n,0n,'maxw',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 28:
      {
        return [0,28n,0n,'minh',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 29:
      {
        return [0,29n,0n,'maxh',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 30:
      {
        return [0,30n,0n,'ar',ui_style_classify$numberKey$htol58(ctx_0,style_1[1])];
      }
    case 31:
      {
        return [0,31n,0n,'bg',ui_style_classify$colorKey$htol58(ctx_0,style_1[1])];
      }
    case 32:
      {
        return [0,32n,0n,'fg',ui_style_classify$colorKey$htol58(ctx_0,style_1[1])];
      }
    case 33:
      {
        return [0,33n,0n,'bw',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 34:
      {
        const edge_39=style_1[1];
        const length_40=style_1[2];
        let $t21;
        switch(edge_39){
          case 0:
            {
              $t21=0n;
            }
            break;
          case 1:
            {
              $t21=1n;
            }
            break;
          case 2:
            {
              $t21=2n;
            }
            break;
          case 3:
            {
              $t21=3n;
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,34n,$t21,'be',ui_style_classify$edgeKey$htol58(ctx_0,edge_39,length_40)];
      }
    case 35:
      {
        return [0,35n,0n,'bc',ui_style_classify$colorKey$htol58(ctx_0,style_1[1])];
      }
    case 36:
      {
        let $t23;
        const $t24=style_1[1];
        switch($t24){
          case 0:
            {
              $t23='none';
            }
            break;
          case 1:
            {
              $t23='solid';
            }
            break;
          case 2:
            {
              $t23='dashed';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,36n,0n,'bs',$t23];
      }
    case 37:
      {
        return [0,37n,0n,'r',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 38:
      {
        const length_45=style_1[2];
        let $t25;
        const $t26=style_1[1];
        switch($t26){
          case 0:
            {
              $t25=$k10;
            }
            break;
          case 1:
            {
              $t25=$k11;
            }
            break;
          case 2:
            {
              $t25=$k12;
            }
            break;
          case 3:
            {
              $t25=$k13;
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        const index_46=$t25[0];
        const name_47=$t25[1];
        return [0,38n,index_46,'rc',$str_format(ctx_0,name_47+'-'+ui_style_classify$lengthKey$htol58(ctx_0,length_45))];
      }
    case 39:
      {
        return [0,39n,0n,'op',ui_style_classify$numberKey$htol58(ctx_0,style_1[1])];
      }
    case 40:
      {
        const text_107=ui_style_classify$shadowCss$htol58(ctx_0,style_1[1]);
        return [0,40n,0n,'sh',$str_format(ctx_0,'#'+text_107)];
      }
    case 41:
      {
        const layers_50=style_1[1];
        $fromShared(style_1,layers_50);
        const text_109=$list_join($list_mapCtx(layers_50,ctx_0,(c_51,layer_52)=>ui_style_classify$shadowCss$htol58(c_51,layer_52)),ctx_0,',');
        return [0,41n,0n,'sh',$str_format(ctx_0,'#'+text_109)];
      }
    case 42:
      {
        let $t27;
        const $t28=style_1[1];
        switch($t28[0]){
          case 0:
            {
              $t27='ui-sans-serif,system-ui,sans-serif';
            }
            break;
          case 1:
            {
              $t27='ui-serif,Georgia,serif';
            }
            break;
          case 2:
            {
              $t27='ui-monospace,SFMono-Regular,monospace';
            }
            break;
          case 3:
            {
              const name_54=$t28[1];
              let $t29;
              const $t30=$t28[2];
              switch($t30){
                case 0:
                  {
                    $t29='ui-sans-serif,sans-serif';
                  }
                  break;
                case 1:
                  {
                    $t29='ui-serif,serif';
                  }
                  break;
                case 2:
                  {
                    $t29='ui-monospace,monospace';
                  }
                  break;
                default:
                  {
                    $abort('no arm matched');
                  }
                  break;
              }
              const behind_56=$t29;
              $t27=$str_format(ctx_0,'"'+name_54+'",'+behind_56);
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        const text_111=$t27;
        return [0,42n,0n,'ff',$str_format(ctx_0,'#'+text_111)];
      }
    case 43:
      {
        return [0,43n,0n,'fs',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 44:
      {
        let $t31;
        const $t32=style_1[1];
        switch($t32){
          case 0:
            {
              $t31='regular';
            }
            break;
          case 1:
            {
              $t31='medium';
            }
            break;
          case 2:
            {
              $t31='semibold';
            }
            break;
          case 3:
            {
              $t31='bold';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,44n,0n,'fw',$t31];
      }
    case 45:
      {
        let $t33;
        const $t34=style_1[1];
        if($t34){
          $t33='italic';
        }else if(!$t34){
          $t33='normal';
        }else{
          $abort('no arm matched');
        }
        return [0,45n,0n,'it',$t33];
      }
    case 46:
      {
        return [0,46n,0n,'lh',ui_style_classify$numberKey$htol58(ctx_0,style_1[1])];
      }
    case 47:
      {
        return [0,47n,0n,'ls',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 48:
      {
        return [0,48n,0n,'ta',ui_style_classify$alignKey(style_1[1])];
      }
    case 49:
      {
        let $t35;
        const $t36=style_1[1];
        switch($t36){
          case 0:
            {
              $t35='aswritten';
            }
            break;
          case 1:
            {
              $t35='upper';
            }
            break;
          case 2:
            {
              $t35='lower';
            }
            break;
          case 3:
            {
              $t35='capitalize';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,49n,0n,'tc',$t35];
      }
    case 50:
      {
        let $t37;
        const $t38=style_1[1];
        switch($t38){
          case 0:
            {
              $t37='none';
            }
            break;
          case 1:
            {
              $t37='underline';
            }
            break;
          case 2:
            {
              $t37='strike';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,50n,0n,'tl',$t37];
      }
    case 51:
      {
        let $t39;
        const $t40=style_1[1];
        switch($t40){
          case 0:
            {
              $t39='wrap';
            }
            break;
          case 1:
            {
              $t39='nowrap';
            }
            break;
          case 2:
            {
              $t39='balance';
            }
            break;
          case 3:
            {
              $t39='pretty';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,51n,0n,'tw',$t39];
      }
    case 52:
      {
        const lines_66=style_1[1];
        let $t41;
        const $t42=lines_66>0n;
        if($t42){
          $t41=ui_style_classify$integerKey$htol58(ctx_0,lines_66);
        }else if(!$t42){
          $t41='0';
        }else{
          $abort('no arm matched');
        }
        return [0,52n,0n,'trunc',$t41];
      }
    case 53:
      {
        let $t43;
        const $t44=style_1[1];
        switch($t44){
          case 0:
            {
              $t43='default';
            }
            break;
          case 1:
            {
              $t43='pointer';
            }
            break;
          case 2:
            {
              $t43='text';
            }
            break;
          case 3:
            {
              $t43='notallowed';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,53n,0n,'cur',$t43];
      }
    case 54:
      {
        let $t45;
        const $t46=style_1[1];
        switch($t46){
          case 0:
            {
              $t45='none';
            }
            break;
          case 1:
            {
              $t45='disc';
            }
            break;
          case 2:
            {
              $t45='decimal';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,54n,0n,'lm',$t45];
      }
    case 55:
      {
        const edge_69=style_1[1];
        const length_70=style_1[2];
        let $t47;
        switch(edge_69){
          case 0:
            {
              $t47=0n;
            }
            break;
          case 1:
            {
              $t47=1n;
            }
            break;
          case 2:
            {
              $t47=2n;
            }
            break;
          case 3:
            {
              $t47=3n;
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,55n,$t47,'bleed',ui_style_classify$edgeKey$htol58(ctx_0,edge_69,length_70)];
      }
    case 56:
      {
        const y_72=style_1[2];
        return [0,56n,0n,'tr',$str_format(ctx_0,ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])+'-'+ui_style_classify$lengthKey$htol58(ctx_0,y_72))];
      }
    case 57:
      {
        let $t49;
        const $t50=style_1[1];
        if($t50){
          $t49='clip';
        }else if(!$t50){
          $t49='visible';
        }else{
          $abort('no arm matched');
        }
        return [0,57n,0n,'clip',$t49];
      }
    case 58:
      {
        let $t51;
        const $t52=style_1[1];
        if($t52){
          $t51='none';
        }else if(!$t52){
          $t51='auto';
        }else{
          $abort('no arm matched');
        }
        return [0,58n,0n,'pass',$t51];
      }
    case 59:
      {
        return [0,59n,0n,'bdblur',ui_style_classify$lengthKey$htol58(ctx_0,style_1[1])];
      }
    case 60:
      {
        return [0,60n,0n,'caret',ui_style_classify$colorKey$htol58(ctx_0,style_1[1])];
      }
    case 61:
      {
        return $k14;
      }
    case 62:
      {
        let $t53;
        const $t54=style_1[1];
        if($t54===0){
          $t53='pulse';
        }else if($t54===1){
          $t53='spin';
        }else{
          $abort('no arm matched');
        }
        return [0,62n,0n,'anim',$t53];
      }
    case 63:
      {
        let $t55;
        const $t56=style_1[1];
        if($t56){
          $t55='on';
        }else if(!$t56){
          $t55='off';
        }else{
          $abort('no arm matched');
        }
        return [0,63n,0n,'rm',$t55];
      }
    case 64:
      {
        let $t57;
        const $t58=style_1[1];
        if($t58===0){
          $t57='proportional';
        }else if($t58===1){
          $t57='tabular';
        }else{
          $abort('no arm matched');
        }
        return [0,64n,0n,'fig',$t57];
      }
    case 65:
      {
        let $t59;
        const $t60=style_1[1];
        if($t60===0){
          $t59='chain';
        }else if($t60===1){
          $t59='contain';
        }else{
          $abort('no arm matched');
        }
        return [0,65n,0n,'overscroll',$t59];
      }
    case 66:
      {
        return [0,66n,0n,'order',ui_style_classify$integerKey$htol58(ctx_0,style_1[1])];
      }
    case 67:
      {
        let $t61;
        const $t62=style_1[1];
        switch($t62){
          case 0:
            {
              $t61='block';
            }
            break;
          case 1:
            {
              $t61='inline';
            }
            break;
          case 2:
            {
              $t61='both';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,67n,0n,'try',$t61];
      }
    case 68:
      {
        let $t63;
        const $t64=style_1[1];
        switch($t64){
          case 0:
            {
              $t63='x';
            }
            break;
          case 1:
            {
              $t63='y';
            }
            break;
          case 2:
            {
              $t63='both';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,68n,0n,'room',$t63];
      }
    case 69:
      {
        let $t65;
        const $t66=style_1[1];
        switch($t66){
          case 0:
            {
              $t65='x';
            }
            break;
          case 1:
            {
              $t65='y';
            }
            break;
          case 2:
            {
              $t65='both';
            }
            break;
          default:
            {
              $abort('no arm matched');
            }
            break;
        }
        return [0,69n,0n,'shift',$t65];
      }
    default:
      {
        return $k9;
      }
  }
}
function ui_style_classify$atom$htol58(ctx_0,variant_1,sub_2,state_3,screen_4,abbreviation_5,key_6){
  const slot_9=$ovI64($ovI64($ovI64($ovI64($ovI64($ovI64((variant_1===41n?40n:variant_1)*5n)+sub_2)*40n)+$ovI64($ovI64(state_3+1n)*5n))+screen_4)+1n);
  return [slot_9,$str_format(ctx_0,(screen_4===0n?'sm_':screen_4===1n?'md_':screen_4===2n?'lg_':screen_4===3n?'xl_':'')+(state_3===0n?'hover_':state_3===1n?'focus_':state_3===2n?'focuswithin_':state_3===3n?'active_':state_3===4n?'disabled_':state_3===5n?'checked_':state_3===6n?'invalid_':'')+abbreviation_5+'-'+key_6)];
}
function ui_style_classify$alignKey(align_0){
  switch(align_0){
    case 0:
      {
        return 'start';
      }
    case 1:
      {
        return 'center';
      }
    case 2:
      {
        return 'end';
      }
    case 3:
      {
        return 'stretch';
      }
    case 4:
      {
        return 'between';
      }
    case 5:
      {
        return 'around';
      }
    case 6:
      {
        return 'evenly';
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function ui_style_classify$integerKey$htol58(ctx_0,n_1){
  const $t1=n_1<0n;
  if($t1){
    return $str_format(ctx_0,'n'+$str_fromInt(ctx_0,$ovI64(0n-n_1)));
  }else if(!$t1){
    return $str_fromInt(ctx_0,n_1);
  }else{
    $abort('no arm matched');
  }
}
function ui_style_classify$edgeKey$htol58(ctx_0,edge_1,length_2){
  let $t1;
  switch(edge_1){
    case 0:
      {
        $t1='top';
      }
      break;
    case 1:
      {
        $t1='bottom';
      }
      break;
    case 2:
      {
        $t1='start';
      }
      break;
    case 3:
      {
        $t1='end';
      }
      break;
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
  const name_3=$t1;
  return $str_format(ctx_0,name_3+'-'+ui_style_classify$lengthKey$htol58(ctx_0,length_2));
}
function ui_style_classify$lengthKey$htol58(ctx_0,length_1){
  switch(length_1[0]){
    case 0:
      {
        return ui_style_classify$integerKey$htol58(ctx_0,length_1[1]);
      }
    case 1:
      {
        return $str_format(ctx_0,'r'+ui_style_classify$numberKey$htol58(ctx_0,length_1[1]));
      }
    case 2:
      {
        return $str_format(ctx_0,'e'+ui_style_classify$numberKey$htol58(ctx_0,length_1[1]));
      }
    case 3:
      {
        return $str_format(ctx_0,'pc'+ui_style_classify$numberKey$htol58(ctx_0,length_1[1]));
      }
    case 4:
      {
        return 'auto';
      }
    case 5:
      {
        return 'full';
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function ui_style_classify$numberKey$htol58(ctx_0,n_1){
  return $str_replace($str_replace(ui_style_classify$number$htol58(ctx_0,n_1),ctx_0,'.','_'),ctx_0,'-','n');
}
function ui_style_classify$colorKey$htol58(ctx_0,color_1){
  switch(color_1[0]){
    case 0:
      {
        const g_3=color_1[2];
        const b_4=color_1[3];
        return $str_format(ctx_0,ui_style_classify$hex$htol58(ctx_0,color_1[1])+ui_style_classify$hex$htol58(ctx_0,g_3)+ui_style_classify$hex$htol58(ctx_0,b_4));
      }
    case 1:
      {
        const g_6=color_1[2];
        const b_7=color_1[3];
        const a_8=color_1[4];
        return $str_format(ctx_0,ui_style_classify$hex$htol58(ctx_0,color_1[1])+ui_style_classify$hex$htol58(ctx_0,g_6)+ui_style_classify$hex$htol58(ctx_0,b_7)+'a'+ui_style_classify$numberKey$htol58(ctx_0,a_8));
      }
    case 2:
      {
        return ui_style_classify$tokenKey$htol58(ctx_0,color_1[1]);
      }
    case 3:
      {
        return 'none';
      }
    case 4:
      {
        return 'inherit';
      }
    case 5:
      {
        const a_11=color_1[2];
        return $str_format(ctx_0,ui_style_classify$tokenKey$htol58(ctx_0,color_1[1])+'a'+ui_style_classify$numberKey$htol58(ctx_0,a_11));
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function ui_style_classify$shadowCss$htol58(ctx_0,shadow_1){
  const offset_2=$str_format(ctx_0,ui_style_classify$lengthCss$htol58(ctx_0,shadow_1[0])+' '+ui_style_classify$lengthCss$htol58(ctx_0,shadow_1[1]));
  const size_3=$str_format(ctx_0,ui_style_classify$lengthCss$htol58(ctx_0,shadow_1[2])+' '+ui_style_classify$lengthCss$htol58(ctx_0,shadow_1[3]));
  let $t1;
  const $t2=shadow_1[4];
  switch($t2[0]){
    case 0:
      {
        $t1=$str_format(ctx_0,'rgb('+ui_style_classify$channels$htol58(ctx_0,$t2[1],$t2[2],$t2[3])+')');
      }
      break;
    case 1:
      {
        const a_12=$t2[4];
        $t1=$str_format(ctx_0,'rgba('+ui_style_classify$channels$htol58(ctx_0,$t2[1],$t2[2],$t2[3])+','+ui_style_classify$number$htol58(ctx_0,a_12)+')');
      }
      break;
    case 2:
      {
        const token_13=$t2[1];
        $t1=$str_format(ctx_0,'var(--'+token_13[0]+'-'+token_13[1]+')');
      }
      break;
    case 3:
      {
        $t1='transparent';
      }
      break;
    case 4:
      {
        $t1='inherit';
      }
      break;
    case 5:
      {
        const token_14=$t2[1];
        const percent_16=ui_style_classify$number$htol58(ctx_0,$t2[2]*100);
        $t1=$str_format(ctx_0,'color-mix(in srgb,var(--'+token_14[0]+'-'+token_14[1]+') '+percent_16+'%,transparent)');
      }
      break;
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
  return $str_format(ctx_0,offset_2+' '+size_3+' '+$t1);
}
function ui_style_classify$lengthCss$htol58(ctx_0,length_1){
  switch(length_1[0]){
    case 0:
      {
        return $str_format(ctx_0,$str_fromInt(ctx_0,length_1[1])+'px');
      }
    case 1:
      {
        return $str_format(ctx_0,ui_style_classify$number$htol58(ctx_0,length_1[1])+'rem');
      }
    case 2:
      {
        return $str_format(ctx_0,ui_style_classify$number$htol58(ctx_0,length_1[1])+'em');
      }
    case 3:
      {
        return $str_format(ctx_0,ui_style_classify$number$htol58(ctx_0,length_1[1])+'%');
      }
    case 4:
      {
        return 'auto';
      }
    case 5:
      {
        return '100%';
      }
    default:
      {
        $abort('no arm matched');
      }
      break;
  }
}
function ui_style_classify$channels$htol58(ctx_0,r_1,g_2,b_3){
  return $str_format(ctx_0,$str_fromInt(ctx_0,r_1)+','+$str_fromInt(ctx_0,g_2)+','+$str_fromInt(ctx_0,b_3));
}
function ui_style_classify$number$htol58(ctx_0,n_1){
  const text_2=$str_fromFloat(ctx_0,n_1);
  const $t1=$str_endsWith(text_2,'.0');
  if($t1){
    return $str_slice(text_2,0n,$ovI64($str_length(text_2)-2n));
  }else if(!$t1){
    return text_2;
  }else{
    $abort('no arm matched');
  }
}
function ui_style_classify$hex$htol58(ctx_0,n_1){
  const digits_2='0123456789abcdef';
  if(n_1>=0n&&n_1<256n){
    const high_3=$str_slice(digits_2,n_1/16n,$ovI64(n_1/16n+1n));
    const low_4=$str_slice(digits_2,n_1%16n,$ovI64(n_1%16n+1n));
    return $str_format(ctx_0,high_3+low_4);
  }else{
    return '?';
  }
}
function ui_style_classify$tokenKey$htol58(ctx_0,token_1){
  const $t1=ui_style_classify$plain$htol58(ctx_0,token_1[0]);
  const $t2=[$t1,ui_style_classify$plain$htol58(ctx_0,token_1[1])];
  if($t2[0]&&$t2[1]){
    return $str_format(ctx_0,'t_'+token_1[0]+'_'+token_1[1]);
  }else{
    const text_9=$str_format(ctx_0,token_1[0]+'\u0001'+token_1[1]);
    return $str_format(ctx_0,'t_'+$str_format(ctx_0,'#'+text_9));
  }
}
function ui_style_classify$plain$htol58(ctx_0,text_1){
  const $t1=$str_length(text_1)===0n;
  if($t1){
    return false;
  }else if(!$t1){
    const self_3=$str_splitAny(text_1,ctx_0,'0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ');
    return $list_length(self_3)===0n;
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
