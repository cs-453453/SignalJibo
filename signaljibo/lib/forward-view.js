// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var names=['forwardTitle','forwardHint','forwardPage','forwardBack','forwardBackLabel','forwardSend','forwardSendLabel','forwardEarlier','forwardEarlierLabel','forwardLater','forwardLaterLabel'];
for(var i=0;i<4;i++)names.push('forwardPeer'+i,'forwardPeer'+i+'Label');
function peers(self){
    var seen=Object.create(null);return self.history.map(function(item){return item.peer;}).reverse().concat(Object.keys(self.contacts)).filter(function(peer){
        if(seen[peer]||self.blocked.indexOf(peer)>=0)return false;seen[peer]=true;return true;
    });
}
function name(self,peer){return String(self.contacts[peer]||peer).slice(0,32);}
function components(views,self,label){
    var list=[];
    function touch(id,caption,x,y,w,h,action){
        list.push({type:'Button',id:id,assets:[],position:{x:x,y:y},hitArea:{x:0,y:0,width:w,height:h},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())action();}}}});
        list.push(label(id+'Label',caption,x+w/2,y+h/2,35,w-8,'#25F2FB'));
    }
    list.push(label('forwardTitle','Forward message',640,60,52,1100,'#FFFFFF'));
    list.push(label('forwardHint','Choose a recipient',640,126,30,1100,'#BBC6CA'));
    list.push(label('forwardPage',' ',640,541,26,600,'#BBC6CA'));
    for(var i=0;i<4;i++)(function(i){touch('forwardPeer'+i,' ',190,164+i*87,900,76,function(){if(self.state==='group')self.selectGroupMember(i);else self.chooseForwardPeer(i);});})(i);
    touch('forwardEarlier','‹',50,500,130,92,function(){if(self.state==='group')self.pageGroup(-1);else self.pageForward(-1);});
    touch('forwardLater','›',1100,500,130,92,function(){if(self.state==='group')self.pageGroup(1);else self.pageForward(1);});
    touch('forwardBack','Cancel',180,614,360,84,function(){self.back();});
    touch('forwardSend','Send',740,614,360,84,function(){if(self.state==='group')self.groupListAction();else self.sendForward();});
    return list;
}
function render(self){
    var list=peers(self),first=self.forwardPage*4;
    function set(id,text){self.view.getComponentById(id).text=text||' ';}
    function show(id,visible){self.show(id,visible);self.show(id+'Label',visible);}
    set('forwardTitle','Forward message');set('forwardBackLabel','Cancel');set('forwardSendLabel','Send');
    set('forwardHint',self.forwardPeer?'Send this message to '+name(self,self.forwardPeer)+'?':'Choose a recipient');
    set('forwardPage',list.length?(first+1)+'–'+Math.min(first+4,list.length)+' of '+list.length:'No conversations');
    for(var i=0;i<4;i++){var peer=list[first+i];show('forwardPeer'+i,!!peer);set('forwardPeer'+i+'Label',peer?(peer===self.forwardPeer?'✓ ':'')+name(self,peer):'');}
    show('forwardEarlier',first>0);show('forwardLater',first+4<list.length);show('forwardSend',!!self.forwardPeer&&list.indexOf(self.forwardPeer)>=0);
}
module.exports={names:names,components:components,render:render,peers:peers};
