// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var names=['conversationTitle','conversationHint','conversationPin','conversationPinLabel','conversationArchive','conversationArchiveLabel','conversationBack','conversationBackLabel','conversationMembers','conversationMembersLabel','conversationRename','conversationRenameLabel'];
function components(views,self,label){
    var list=[label('conversationTitle','Conversation',640,75,56,1100,'#FFFFFF'),label('conversationHint','Changes apply to this Jibo',640,150,32,1100,'#BBC6CA')];
    function touch(id,caption,y,action){
        list.push({type:'Button',id:id,assets:[],position:{x:220,y:y},hitArea:{x:0,y:0,width:840,height:95},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())action();}}}});
        list.push(label(id+'Label',caption,640,y+48,42,830,'#25F2FB'));
    }
    touch('conversationPin','Pin chat',175,function(){if(self.state==='groupMember')self.confirmGroupRole();else if(self.isGroupInvited())self.respondGroupInvite(true);else self.setConversation(self.pinned.indexOf(self.peer)>=0?'unpin':'pin');});
    touch('conversationArchive','Archive chat',290,function(){if(self.state==='groupMember')self.confirmGroupRemove();else if(self.isGroupInvited())self.respondGroupInvite(false);else self.setConversation(self.archived.indexOf(self.peer)>=0?'unarchive':'archive');});
    list.push({type:'Button',id:'conversationMembers',assets:[],position:{x:180,y:405},hitArea:{x:0,y:0,width:500,height:95},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())self.openGroupMembers();}}}});
    list.push(label('conversationMembersLabel','Group members',430,453,36,500,'#25F2FB'));
    list.push({type:'Button',id:'conversationRename',assets:[],position:{x:700,y:405},hitArea:{x:0,y:0,width:400,height:95},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())self.beginKeyboard('groupRename');}}}});
    list.push(label('conversationRenameLabel','Rename',900,453,36,400,'#25F2FB'));
    touch('conversationBack','Back',560,function(){self.back();});
    return list;
}
function render(self){
    if(self.state==='groupMember'){
        var info=self.groups[self.peer]||{},admins=info.admins||[],members=info.members||[];
        self.view.getComponentById('conversationTitle').text=String(self.contacts[self.groupSelected]||self.groupSelected).slice(0,42);
        self.view.getComponentById('conversationHint').text=self.groupConfirm?'Tap again to confirm':'Group member options';
        self.view.getComponentById('conversationPinLabel').text=self.groupConfirm==='role'?'Confirm role':admins.indexOf(self.groupSelected)>=0?'Make member':'Make admin';
        self.view.getComponentById('conversationArchiveLabel').text=self.groupConfirm==='remove'?'Confirm removal':'Remove member';
        var role=members.indexOf(self.groupSelected)>=0;self.show('conversationPin',role);self.show('conversationPinLabel',role);self.show('conversationMembers',false);self.show('conversationMembersLabel',false);self.show('conversationRename',false);self.show('conversationRenameLabel',false);return;
    }
    if(self.isGroupInvited()){
        self.view.getComponentById('conversationTitle').text=String(self.contacts[self.peer]||'Group invitation').slice(0,42);
        self.view.getComponentById('conversationHint').text='You have been invited to this group';
        self.view.getComponentById('conversationPinLabel').text='Accept invitation';self.view.getComponentById('conversationArchiveLabel').text=self.groupConfirm==='decline'?'Confirm decline':'Decline invitation';
        ['conversationMembers','conversationMembersLabel','conversationRename','conversationRenameLabel'].forEach(function(id){self.show(id,false);});return;
    }
    self.view.getComponentById('conversationHint').text='Changes apply to this Jibo';
    var group=!!self.groups[self.peer];self.show('conversationMembers',group);self.show('conversationMembersLabel',group);var admin=group&&(self.groups[self.peer].admins||[]).indexOf(self.ownPeer)>=0;self.show('conversationRename',admin);self.show('conversationRenameLabel',admin);
    self.view.getComponentById('conversationTitle').text=String(self.contacts[self.peer]||self.peer||'Conversation').slice(0,42);
    self.view.getComponentById('conversationPinLabel').text=self.pinned.indexOf(self.peer)>=0?'Unpin chat':'Pin chat';
    self.view.getComponentById('conversationArchiveLabel').text=self.archived.indexOf(self.peer)>=0?'Unarchive chat':'Archive chat';
}
module.exports={names:names,components:components,render:render};
