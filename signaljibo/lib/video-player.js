// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var WIDTH=1280,HEIGHT=184,BAR_X=180,BAR_WIDTH=920,STEPS=20;
var names=['playerPlay','playerPlayLabel','playerTime','playerFullscreen','playerFullscreenLabel','playerBack','playerBackLabel','playerSend','playerSendLabel','playerNext','playerNextLabel'];
for(var i=0;i<=STEPS;i++)names.push('playerSeek'+i);
function duration(element){
    if(!element)return 0;
    if(isFinite(element.duration)&&element.duration>0)return element.duration;
    try{if(element.seekable&&element.seekable.length){var end=element.seekable.end(element.seekable.length-1);if(isFinite(end)&&end>0)return end;}}catch(_){}
    return isFinite(element.signalJiboDuration)&&element.signalJiboDuration>0?element.signalJiboDuration:0;
}
function clock(seconds){
    seconds=Math.max(0,Math.floor(isFinite(seconds)?seconds:0));
    var minutes=Math.floor(seconds/60),rest=seconds%60;
    return minutes+':'+('0'+rest).slice(-2);
}
function seek(element,ratio){
    var total=duration(element);if(!total)return false;
    try{element.currentTime=Math.max(0,Math.min(1,ratio))*total;return true;}catch(_){return false;}
}
function components(views,self,label){
    var list=[];
    function area(id,x,y,w,h,fn){list.push({type:'Button',id:id,assets:[],position:{x:x,y:y},hitArea:{x:0,y:0,width:w,height:h},action:{type:views.ActionData.CALLBACK,data:{callback:function(){if(self.active())fn();}}}});}
    function touch(id,caption,x,w,fn){area(id,x,632,w,78,fn);list.push(label(id+'Label',caption,x+w/2,671,32,w-8,'#FFFFFF'));}
    touch('playerBack','Back',24,190,function(){self.cancelAttachment();});
    touch('playerPlay','Pause',225,230,function(){self.toggleAttachmentPlayback();});
    touch('playerFullscreen','Fullscreen',465,305,function(){self.toggleAttachmentFullscreen();});
    touch('playerSend','Send',780,220,function(){self.sendAttachment();});
    touch('playerNext','Next',780,220,function(){self.nextAttachment();});
    list.push(label('playerTime','0:00 / 0:00',640,606,27,460,'#FFFFFF'));
    var step=BAR_WIDTH/STEPS;
    for(var i=0;i<=STEPS;i++)(function(i){area('playerSeek'+i,BAR_X+i*step-step/2,540,step,52,function(){self.seekAttachment(i/STEPS);});})(i);
    return list;
}
function draw(self){
    if(!self.view||!self.view.stage||!global.PIXI||typeof document==='undefined')return;
    if(!self.playerCanvas){
        self.playerCanvas=document.createElement('canvas');self.playerCanvas.width=WIDTH;self.playerCanvas.height=HEIGHT;
        self.playerTexture=global.PIXI.Texture.fromCanvas(self.playerCanvas);
        self.playerSprite=new global.PIXI.Sprite(self.playerTexture);self.playerSprite.position.set(0,536);
        self.view.stage.addChildAt(self.playerSprite,1);
    }
    var ctx=self.playerCanvas.getContext('2d'), total=duration(self.attachmentElement);
    var ratio=total?Math.max(0,Math.min(1,self.attachmentElement.currentTime/total)):0;
    ctx.clearRect(0,0,WIDTH,HEIGHT);ctx.fillStyle=self.attachmentFullscreen?'rgba(0,0,0,0.86)':'#000000';ctx.fillRect(0,0,WIDTH,HEIGHT);
    ctx.fillStyle='#56606D';ctx.fillRect(BAR_X,23,BAR_WIDTH,10);
    ctx.fillStyle='#25F2FB';ctx.fillRect(BAR_X,23,BAR_WIDTH*ratio,10);
    ctx.beginPath();ctx.arc(BAR_X+BAR_WIDTH*ratio,28,12,0,Math.PI*2);ctx.fill();
    self.playerTexture.baseTexture.update();
}
function render(self){
    var element=self.attachmentElement,total=duration(element);
    function set(id,text){self.view.getComponentById(id).text=text;}
    set('playerPlayLabel',element&&element.ended?'Replay':element&&element.paused?'Play':'Pause');
    set('playerTime',clock(element&&element.currentTime)+' / '+(total?clock(total):'–:––'));
    set('playerFullscreenLabel',self.attachmentFullscreen?'Exit fullscreen':'Fullscreen');
    var video=self.attachmentPreview&&self.attachmentPreview.type.indexOf('video/')===0;
    ['playerFullscreen','playerFullscreenLabel'].forEach(function(id){self.show(id,video);});
    var send=!self.attachmentItem,next=!!(self.attachmentItem&&self.attachmentItem.attachments.length>1);
    ['playerSend','playerSendLabel'].forEach(function(id){self.show(id,send);});
    ['playerNext','playerNextLabel'].forEach(function(id){self.show(id,next);});
    for(var i=0;i<=STEPS;i++)self.show('playerSeek'+i,!!total);
    draw(self);
}
function clear(self){
    if(self.playerSprite){if(self.playerSprite.parent)self.playerSprite.parent.removeChild(self.playerSprite);self.playerSprite.destroy();self.playerTexture.destroy(true);}
    self.playerSprite=null;self.playerTexture=null;self.playerCanvas=null;
}
module.exports={names:names,components:components,render:render,clear:clear,duration:duration,clock:clock,seek:seek};
