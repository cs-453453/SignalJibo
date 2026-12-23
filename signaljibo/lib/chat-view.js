// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
// Native BEam text-chat view. A synthetic session is always labelled as such.
var bubbles=require('./bubbles');
var KEYS = ['1234567890','qwertyuiop','asdfghjkl-','zxcvbnm:.?'];
var NAMES = ['chTitle','chNotice','chPeer','chManage','chArchive','chArchiveLabel','chDraft','chBack','chNew','chNewGroup','chNewGroupLabel','chSearch','chSearchLabel','chSync','chSyncLabel','chCompose','chOlder','chNewer','chHistoryOlder','chHistoryOlderLabel','chHistoryNewer','chHistoryNewerLabel','chPage','chBackLabel','chPhoto','chPhotoLabel','chClip','chClipLabel','chVoiceNote','chVoiceNoteLabel','chVoiceCall','chVoiceCallLabel','chVideoCall','chVideoCallLabel','chBackground','chBackgroundLabel','chTestCall','chTestCallLabel','chNewLabel','chComposeLabel','chOlderLabel','chNewerLabel'];
for(var i=0;i<4;i++){NAMES.push('chContact'+i,'chContactLabel'+i);}
for(var i=0;i<5;i++){NAMES.push('chLine'+i,'chItem'+i);}
var KEY_NAMES=['keyTitle','keyText','keyDone','keyCancel','keyErase','keySpace','keyShift','keyDoneLabel','keyCancelLabel','keyEraseLabel','keySpaceLabel','keyShiftLabel'];
for(var r=0;r<4;r++)for(var c=0;c<10;c++)KEY_NAMES.push('key'+r+c,'keyLabel'+r+c);
function cut(text,limit){ text=String(text||'').replace(/[\r\n\t]+/g,' '); return text.length>limit ? text.slice(0,limit-1)+'…':text; }
function label(component,text){if(component)component.text=text||' ';}
function name(peer,self){return self.demo?'Test contact':cut(self.contacts[peer]||peer,22);}
function messages(self){return self.history.filter(function(m){return m.peer===self.peer;});}
function items(self){var list=messages(self),end=Math.max(0,list.length-self.messagePage*5);return list.slice(Math.max(0,end-5),end);}
module.exports={
    names:NAMES, keys:KEY_NAMES,items:items,messages:messages,clear:bubbles.clear,
    components:function(views,self,labelDef,buttonDef,ownIcon){
        var list=[];var callback=function(fn){return {type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())fn();}}};};
        function area(id,x,y,w,h,fn){list.push({type:'Button',id:id,assets:[],position:{x:x,y:y},hitArea:{x:0,y:0,width:w,height:h},action:callback(fn)});}
        function text(id,value,x,y,size,w,fill){list.push(labelDef(id,value,x,y,size,w,fill||'#FFFFFF'));}
        function touch(id,caption,x,y,w,h,fn,fill){area(id,x,y,w,h,fn);text(id+'Label',caption,x+w/2,y+h/2,32,w-4,fill);}
        text('chTitle','Messages',640,52,48,1000);text('chNotice',' ',640,108,26,1100,'#BBC6CA');
        text('chPeer','Choose a conversation',830,153,36,510);
        area('chManage',570,126,510,54,function(){self.manageConversation();});
        for(var i=0;i<4;i++) (function(i){area('chContact'+i,35,151+i*90,365,80,function(){self.selectPeer(i);});text('chContactLabel'+i,' ',215,191+i*90,32,350,'#25F2FB');})(i);
        for(i=0;i<5;i++)(function(i){area('chItem'+i,420,185+i*80,820,80,function(){self.openMessage(i);});text('chLine'+i,' ',820,225+i*80,32,790);})(i);
        text('chDraft',' ',815,565,27,780,'#BBC6CA');text('chPage',' ',215,520,25,370,'#BBC6CA');
        touch('chOlder','‹',35,535,95,55,function(){self.pageContacts(-1);},'#25F2FB');
        touch('chNewer','›',295,535,95,55,function(){self.pageContacts(1);},'#25F2FB');
        touch('chArchive','Archive',130,535,165,55,function(){self.toggleArchive();},'#25F2FB');
        touch('chHistoryOlder','Earlier',425,126,135,54,function(){self.pageMessages(1);},'#25F2FB');
        touch('chHistoryNewer','Later',1090,126,150,54,function(){self.pageMessages(-1);},'#25F2FB');
        touch('chVoiceCall','Voice call',35,20,235,65,function(){self.beginMedia(false,false);},'#25F2FB');
        touch('chVideoCall','Video call',990,20,250,65,function(){self.beginMedia(false,true);},'#25F2FB');
        touch('chNewGroup','New group',35,100,190,48,function(){self.beginKeyboard('groupCreate');},'#25F2FB');
        touch('chBackground','Test closed call',35,445,365,60,function(){self.testBackgroundCall();},'#25F2FB');
        touch('chTestCall','Test call',35,620,270,70,function(){self.testCall();},'#25F2FB');
        touch('chSync','Sync',235,102,155,45,function(){if(self.chatSession&&self.chatSession.syncContacts)self.chatSession.syncContacts();},'#25F2FB');
        touch('chNew','New chat',35,620,165,70,function(){self.beginKeyboard('peer');},'#25F2FB');
        touch('chSearch','Search',205,620,185,70,function(){if(self.searchQuery)self.clearSearch();else self.beginKeyboard('search');},'#25F2FB');
        touch('chCompose','Write message',435,620,285,70,function(){self.beginKeyboard('body');},'#25F2FB');
        touch('chPhoto','Photo',720,620,100,70,function(){self.captureAttachment(false);},'#25F2FB');
        touch('chClip','Clip',820,620,100,70,function(){self.captureAttachment(true);},'#25F2FB');
        touch('chVoiceNote','Voice',920,620,125,70,function(){self.captureVoiceNote();},'#25F2FB');
        touch('chBack','Back',1045,620,180,70,function(){self.back();},'#BBC6CA');
        text('keyTitle','Write a message',640,54,46,1100);text('keyText',' ',640,137,38,1160,'#25F2FB');
        for(var r=0;r<4;r++)for(var c=0;c<10;c++)(function(r,c){var id='key'+r+c;area(id,50+c*118,190+r*91,110,83,function(){self.typeKey(KEYS[r].charAt(c));});text('keyLabel'+r+c,KEYS[r].charAt(c),105+c*118,232+r*91,40,95);})(r,c);
        touch('keyShift','Shift',40,581,200,90,function(){self.upper=!self.upper;self.render();},'#BBC6CA');
        touch('keySpace','Space',245,581,270,90,function(){self.typeKey(' ');},'#BBC6CA');
        touch('keyErase','Delete',520,581,220,90,function(){self.eraseKey();},'#BBC6CA');
        touch('keyCancel','Cancel',745,581,220,90,function(){self.back();},'#BBC6CA');
        touch('keyDone','Send',970,581,270,90,function(){self.finishKeyboard();},'#25F2FB');
        return list;
    },
    render:function(self){
        var view=self.view;
        function set(id,value){label(view.getComponentById(id),value);}
        if(self.state==='keyboard'){
            set('keyTitle',self.keyboardMode==='groupCreate'||self.keyboardMode==='groupRename'?'Group name':self.keyboardMode==='search'?'Search messages or contacts':self.keyboardMode==='peer'?'Signal username or ID':self.keyboardMode==='edit'?'Edit message':self.keyboardMode==='reply'?'Reply to message':'Write a message');
            set('keyText',cut(self.draft,85)||'Tap keys to type');
            set('keyDoneLabel',self.keyboardMode==='groupCreate'?'Create':self.keyboardMode==='groupRename'?'Save':self.keyboardMode==='search'?'Search':self.keyboardMode==='peer'?'Open':self.keyboardMode==='edit'?'Save':'Send');
            for(var r=0;r<4;r++)for(var c=0;c<10;c++)set('keyLabel'+r+c,self.upper?(KEYS[r].charAt(c)==='-'?'_':KEYS[r].charAt(c).toUpperCase()):KEYS[r].charAt(c));
            return;
        }
        set('chTitle',self.demo?'Test messages':'Signal messages');
        set('chNotice',self.chatNotice||(self.demo?'Synthetic account • no live messages':'Encrypted messages'));
        var peers=self.peers(), start=self.contactPage*4;
        var blocked=self.blocked&&self.blocked.indexOf(self.peer)>=0;
        var isGroup=!!self.peer&&self.peer.indexOf("group:")===0;
        var canCall=!self.demo&&self.mediaAvailable&&!!self.peer&&self.peer!==self.ownPeer&&!blocked&&(!isGroup||!!(self.groups[self.peer]&&self.groups[self.peer].members.indexOf(self.ownPeer)>=0));
        ['chVoiceCall','chVoiceCallLabel','chVideoCall','chVideoCallLabel'].forEach(function(id){self.show(id,canCall);});
        self.show('chBackground',self.demo&&self.canTestBackground);self.show('chBackgroundLabel',self.demo&&self.canTestBackground);
        self.show('chTestCall',self.demo);self.show('chTestCallLabel',self.demo);
        self.show('chSync',!self.demo);self.show('chSyncLabel',!self.demo);
        self.show('chNew',!self.demo);self.show('chNewLabel',!self.demo);
        self.show('chNewGroup',!self.demo&&!!self.chatSession&&!!self.chatSession.createGroup);self.show('chNewGroupLabel',!self.demo&&!!self.chatSession&&!!self.chatSession.createGroup);
        self.show('chSearch',!self.demo);self.show('chSearchLabel',!self.demo);set('chSearchLabel',self.searchQuery?'Clear':'Search');
        self.show('chManage',!self.demo&&!!self.peer);self.show('chArchive',!self.demo);self.show('chArchiveLabel',!self.demo);set('chArchiveLabel',self.archiveMode?'Chats':'Archive');
        for(var i=0;i<4;i++){var peer=peers[start+i];self.show('chContact'+i,!!peer);set('chContactLabel'+i,peer?((peer===self.peer?'› ':'')+((self.pinned||[]).indexOf(peer)>=0?'★ ':'')+name(peer,self)):' ');}
        if(self.demo){self.show('chOlder',false);self.show('chOlderLabel',false);self.show('chNewer',false);self.show('chNewerLabel',false);}
        set('chPage',self.demo?' ':peers.length?String(start+1)+'–'+Math.min(start+4,peers.length)+' of '+peers.length:(self.searchQuery?'No matches':self.archiveMode?'No archived chats':'No conversations'));
        set('chPeer',self.peer?name(self.peer,self)+(self.demo?'':' ›'):'Choose a conversation');
        var visible=items(self),total=messages(self).length;
        var canCompose=!!self.peer&&!blocked&&(!isGroup||!!(self.groups[self.peer]&&self.groups[self.peer].members.indexOf(self.ownPeer)>=0));
        var canvas=bubbles.draw(self,visible,canCompose);
        var earlier=self.messagePage*5+5<total,later=self.messagePage>0;
        self.show('chHistoryOlder',earlier);self.show('chHistoryOlderLabel',earlier);self.show('chHistoryNewer',later);self.show('chHistoryNewerLabel',later);
        self.show('chPhoto',!self.demo&&!!self.peer&&!blocked&&(!isGroup||!!(self.groups[self.peer]&&self.groups[self.peer].members.indexOf(self.ownPeer)>=0)));self.show('chPhotoLabel',!self.demo&&!!self.peer&&!blocked&&(!isGroup||!!(self.groups[self.peer]&&self.groups[self.peer].members.indexOf(self.ownPeer)>=0)));
        self.show('chClip',!self.demo&&!!self.peer&&self.canRecordVideo&&!blocked&&(!isGroup||!!(self.groups[self.peer]&&self.groups[self.peer].members.indexOf(self.ownPeer)>=0)));self.show('chClipLabel',!self.demo&&!!self.peer&&self.canRecordVideo&&!blocked&&(!isGroup||!!(self.groups[self.peer]&&self.groups[self.peer].members.indexOf(self.ownPeer)>=0)));
        self.show('chVoiceNote',!self.demo&&!!self.peer&&self.canRecordVoice&&!blocked&&(!isGroup||!!(self.groups[self.peer]&&self.groups[self.peer].members.indexOf(self.ownPeer)>=0)));self.show('chVoiceNoteLabel',!self.demo&&!!self.peer&&self.canRecordVoice&&!blocked&&(!isGroup||!!(self.groups[self.peer]&&self.groups[self.peer].members.indexOf(self.ownPeer)>=0)));
        for(i=0;i<5;i++){var item=visible[i],hasMedia=!!(item&&item.attachments&&item.attachments.length);self.show('chItem'+i,!!item);self.show('chLine'+i,!canvas);set('chLine'+i,item?cut((item.outgoing?'You: ':'Them: ')+item.body+(hasMedia?' · Tap to open':'')+((item.status==='unknown'||item.status==='sending')?' (unconfirmed)':item.status==='delivered'?' ✓':item.status==='read'||item.status==='viewed'?' ✓✓':''),49):' ');}
        set('chDraft',isGroup&&!canCompose?'Group invitation · tap group name':blocked?'Contact blocked on Signal':self.peer?(self.typingPeers&&self.typingPeers[self.peer]>Date.now()?'Typing…':visible.length?'':'Start a conversation'):'Choose a conversation');
        self.show('chCompose',canCompose);self.show('chComposeLabel',canCompose);
    }
};
