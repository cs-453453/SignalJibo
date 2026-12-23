// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var names=['groupTitle','groupHint','groupPage','groupBack','groupBackLabel','groupRename','groupRenameLabel','groupInvite','groupInviteLabel','groupPrevious','groupPreviousLabel','groupNext','groupNextLabel','groupRole','groupRoleLabel','groupRemove','groupRemoveLabel'];
for(var i=0;i<4;i++)names.push('groupMember'+i,'groupMember'+i+'Label');
function rows(self){var group=self.groups[self.peer]||{},members=group.members||[],pending=group.pending||[];
    if(self.groupInviting)return Object.keys(self.contacts).filter(function(id){return id!==self.ownPeer&&id.indexOf('group:')!==0&&members.indexOf(id)<0&&pending.indexOf(id)<0&&self.blocked.indexOf(id)<0;});
    return members.concat(pending);
}
function components(views,self,label){var list=[];
    function touch(id,text,x,y,w,h,fn){list.push({type:'Button',id:id,assets:[],position:{x:x,y:y},hitArea:{x:0,y:0,width:w,height:h},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())fn();}}}});list.push(label(id+'Label',text,x+w/2,y+h/2,32,w-8,'#25F2FB'));}
    list.push(label('groupTitle','Group members',640,45,46,1000,'#FFFFFF'),label('groupHint',' ',640,100,28,1100,'#BBC6CA'),label('groupPage',' ',640,510,26,450,'#BBC6CA'));
    for(var i=0;i<4;i++)(function(i){touch('groupMember'+i,' ',200,140+i*82,880,72,function(){self.selectGroupMember(i);});})(i);
    touch('groupPrevious','‹',45,475,120,72,function(){self.pageGroup(-1);});touch('groupNext','›',1115,475,120,72,function(){self.pageGroup(1);});
    touch('groupBack','Back',25,615,210,80,function(){self.back();});touch('groupRename','Rename',240,615,240,80,function(){self.beginKeyboard('groupRename');});touch('groupInvite','Invite',490,615,220,80,function(){self.toggleGroupInviting();});touch('groupRole','Make admin',710,615,270,80,function(){self.confirmGroupRole();});touch('groupRemove','Remove',990,615,260,80,function(){self.confirmGroupRemove();});
    return list;
}
function render(self){var group=self.groups[self.peer]||{},members=group.members||[],admins=group.admins||[],pending=group.pending||[],list=rows(self),start=self.groupPage*4,admin=admins.indexOf(self.ownPeer)>=0,selected=self.groupSelected,other=!!selected&&selected!==self.ownPeer;
    function set(id,value){self.view.getComponentById(id).text=value||' ';}function show(id,value){self.show(id,value);self.show(id+'Label',value);}
    set('groupTitle',self.groupInviting?'Invite to group':String(self.contacts[self.peer]||'Group members').slice(0,40));
    set('groupHint',self.groupConfirm?'Tap the action again to confirm':self.groupInviting?'Select a contact, then tap Invite':members.length+' members · '+pending.length+' invited');
    for(var i=0;i<4;i++){var id=list[start+i];show('groupMember'+i,!!id);set('groupMember'+i+'Label',id?(id===selected?'✓ ':'')+String(self.contacts[id]||id).slice(0,32)+(id===self.ownPeer?' (you)':admins.indexOf(id)>=0?' · admin':pending.indexOf(id)>=0?' · invited':''):'');}
    set('groupPage',list.length?(start+1)+'–'+Math.min(start+4,list.length)+' of '+list.length:'No contacts');show('groupPrevious',start>0);show('groupNext',start+4<list.length);
    show('groupRename',admin&&!self.groupInviting);show('groupInvite',admin);set('groupInviteLabel',self.groupInviting?(self.groupConfirm==='invite'?'Confirm invite':'Invite selected'):'Invite');
    show('groupRole',admin&&!self.groupInviting&&other&&members.indexOf(selected)>=0);set('groupRoleLabel',self.groupConfirm==='role'?'Confirm role':admins.indexOf(selected)>=0?'Make member':'Make admin');
    show('groupRemove',admin&&!self.groupInviting&&other);set('groupRemoveLabel',self.groupConfirm==='remove'?'Confirm remove':'Remove');
}
module.exports={names:names,components:components,render:render,rows:rows};
