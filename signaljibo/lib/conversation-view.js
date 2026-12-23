// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var names=['conversationTitle','conversationHint','conversationPin','conversationPinLabel','conversationArchive','conversationArchiveLabel','conversationBack','conversationBackLabel','conversationMembers','conversationMembersLabel'];
function components(views,self,label){
    var list=[label('conversationTitle','Conversation',640,75,56,1100,'#FFFFFF'),label('conversationHint','Changes apply to this Jibo',640,150,32,1100,'#BBC6CA')];
    function touch(id,caption,y,action){
        list.push({type:'Button',id:id,assets:[],position:{x:220,y:y},hitArea:{x:0,y:0,width:840,height:95},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())action();}}}});
        list.push(label(id+'Label',caption,640,y+48,42,830,'#25F2FB'));
    }
    touch('conversationPin','Pin chat',175,function(){self.setConversation(self.pinned.indexOf(self.peer)>=0?'unpin':'pin');});
    touch('conversationArchive','Archive chat',290,function(){self.setConversation(self.archived.indexOf(self.peer)>=0?'unarchive':'archive');});
    touch('conversationMembers','Group members',405,function(){self.openGroupMembers();});
    touch('conversationBack','Back',560,function(){self.back();});
    return list;
}
function render(self){
    var group=!!self.groups[self.peer];self.show('conversationMembers',group);self.show('conversationMembersLabel',group);
    self.view.getComponentById('conversationTitle').text=String(self.contacts[self.peer]||self.peer||'Conversation').slice(0,42);
    self.view.getComponentById('conversationPinLabel').text=self.pinned.indexOf(self.peer)>=0?'Unpin chat':'Pin chat';
    self.view.getComponentById('conversationArchiveLabel').text=self.archived.indexOf(self.peer)>=0?'Unarchive chat':'Archive chat';
}
module.exports={names:names,components:components,render:render};
