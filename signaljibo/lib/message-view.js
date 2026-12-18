// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var reactions=['❤️','👍','👎','😂','😮','😢','😡'];
var names=['msgTitle','msgHint','msgBack','msgBackLabel','msgReply','msgReplyLabel','msgForward','msgForwardLabel','msgEdit','msgEditLabel','msgDelete','msgDeleteLabel','msgEarlier','msgEarlierLabel','msgLater','msgLaterLabel'];
for(var i=0;i<6;i++)names.push('msgLine'+i);
for(i=0;i<reactions.length;i++)names.push('msgReact'+i,'msgReact'+i+'Label');

function wrap(value){
    var all=[],line='';
    String(value||'').split(/\s+/).forEach(function(word){
        while(word.length>56){
            if(line){all.push(line);line='';}
            all.push(word.slice(0,56));word=word.slice(56);
        }
        if(line&&line.length+word.length+1>56){all.push(line);line='';}
        line+=(line?' ':'')+word;
    });
    if(line||!all.length)all.push(line);
    return all;
}

module.exports={
    names:names,
    components:function(views,self,label){
        var list=[];
        function text(id,caption,x,y,size,width,fill){list.push(label(id,caption,x,y,size,width,fill||'#FFFFFF'));}
        function touch(id,caption,x,y,w,h,fn,fill,size){
            list.push({type:'Button',id:id,assets:[],position:{x:x,y:y},hitArea:{x:0,y:0,width:w,height:h},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())fn();}}}});
            text(id+'Label',caption,x+w/2,y+h/2,size||32,w-4,fill||'#25F2FB');
        }
        text('msgTitle','Message',640,60,48,1100);
        text('msgHint',' ',640,108,27,1120,'#BBC6CA');
        for(var i=0;i<6;i++)text('msgLine'+i,' ',640,167+i*48,35,1100);
        touch('msgEarlier','‹',40,155,100,220,function(){self.pageDetail(-1);},'#25F2FB',44);
        touch('msgLater','›',1140,155,100,220,function(){self.pageDetail(1);},'#25F2FB',44);
        for(i=0;i<reactions.length;i++)(function(i){
            touch('msgReact'+i,reactions[i],80+i*160,445,150,90,function(){self.reactToMessage(reactions[i]);},'#FFFFFF',44);
        })(i);
        touch('msgBack','Back',25,580,225,100,function(){self.back();},'#BBC6CA');
        touch('msgReply','Reply',250,580,225,100,function(){self.beginMessageAction('reply');});
        touch('msgForward','Forward',475,580,230,100,function(){self.beginForward();});
        touch('msgEdit','Edit',705,580,205,100,function(){self.beginMessageAction('edit');});
        touch('msgDelete','Delete',910,580,345,100,function(){self.deleteMessage();},'#F8787B');
        return list;
    },
    render:function(self){
        var item=self.selectedMessage(),view=self.view;
        function set(id,value){view.getComponentById(id).text=value||' ';}
        function show(id,value){self.show(id,value);self.show(id+'Label',value);}
        if(!item){set('msgTitle','Message unavailable');set('msgHint','Return to the conversation');for(var i=0;i<6;i++)set('msgLine'+i,'');show('msgEarlier',false);show('msgLater',false);}
        else{
            set('msgTitle',self.confirmDelete?'Delete for everyone?':item.outgoing?'Your message':self.contacts[item.peer]||'Message');
            var line=wrap(item.body),last=Math.max(0,Math.ceil(line.length/6)-1);
            self.detailPage=Math.min(self.detailPage,last);
            set('msgHint',self.confirmDelete?'Tap Confirm delete to remove this message':[(item.edited?'Edited':''),line.length>6?'Page '+(self.detailPage+1)+' of '+(last+1):''].filter(Boolean).join(' · '));
            for(var i=0;i<6;i++)set('msgLine'+i,line[self.detailPage*6+i]);
            show('msgEarlier',self.detailPage>0&&!self.confirmDelete);show('msgLater',self.detailPage<last&&!self.confirmDelete);
        }
        var canAct=!!item&&!item.deleted&&!self.demo&&self.chatSession&&item.peer.indexOf("group:")!==0&&!(self.blocked||[]).includes(item.peer);
        var canEdit=canAct&&item.outgoing&&(!item.attachments||!item.attachments.length)&&Date.now()-item.timestamp<=24*60*60*1000;
        var canDelete=canAct&&item.outgoing&&Date.now()-item.timestamp<=24*60*60*1000;
        show('msgForward',!!item&&!item.deleted&&!self.demo&&!!self.chatSession&&(!item.attachments||!item.attachments.length)&&!self.confirmDelete);
        show('msgReply',canAct&&!self.confirmDelete);show('msgEdit',canEdit&&!self.confirmDelete);show('msgDelete',canDelete);
        set('msgDeleteLabel',self.confirmDelete?'Confirm delete':'Delete');
        for(var i=0;i<reactions.length;i++)show('msgReact'+i,canAct&&!self.confirmDelete);
    }
};
