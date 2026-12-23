// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
function rows(self){var group=self.groups[self.peer]||{},members=group.members||[],pending=group.pending||[];
    if(self.groupInviting)return Object.keys(self.contacts).filter(function(id){return id!==self.ownPeer&&id.indexOf('group:')!==0&&members.indexOf(id)<0&&pending.indexOf(id)<0&&self.blocked.indexOf(id)<0;});
    return members.concat(pending);
}
function render(self){var group=self.groups[self.peer]||{},members=group.members||[],admins=group.admins||[],pending=group.pending||[],list=rows(self),start=self.groupPage*4,admin=admins.indexOf(self.ownPeer)>=0,selected=self.groupSelected,other=!!selected&&selected!==self.ownPeer;
    function set(id,value){self.view.getComponentById(id).text=value||' ';}function show(id,value){self.show(id,value);self.show(id+'Label',value);}
    set('forwardTitle',self.groupInviting?'Invite to group':String(self.contacts[self.peer]||'Group members').slice(0,40));
    set('forwardHint',self.groupConfirm?'Tap the action again to confirm':self.groupInviting?'Select a contact, then tap Invite':members.length+' members · '+pending.length+' invited');
    for(var i=0;i<4;i++){var id=list[start+i];show('forwardPeer'+i,!!id);set('forwardPeer'+i+'Label',id?(id===selected?'✓ ':'')+String(self.contacts[id]||id).slice(0,32)+(id===self.ownPeer?' (you)':admins.indexOf(id)>=0?' · admin':pending.indexOf(id)>=0?' · invited':''):'');}
    set('forwardPage',list.length?(start+1)+'–'+Math.min(start+4,list.length)+' of '+list.length:'No contacts');show('forwardEarlier',start>0);show('forwardLater',start+4<list.length);
    show('forwardSend',admin);set('forwardSendLabel',self.groupInviting?(self.groupConfirm==='invite'?'Confirm invite':'Invite selected'):other?'Manage member':'Invite');
    set('forwardBackLabel','Back');
}
module.exports={render:render,rows:rows};
