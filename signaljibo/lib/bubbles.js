// SPDX-License-Identifier: AGPL-3.0-only
'use strict';

var WIDTH=820,HEIGHT=500,ROW=80,MAX_BUBBLE=700;
function rounded(ctx,x,y,w,h,r){
    ctx.beginPath();ctx.moveTo(x+r,y);ctx.lineTo(x+w-r,y);
    ctx.quadraticCurveTo(x+w,y,x+w,y+r);ctx.lineTo(x+w,y+h-r);
    ctx.quadraticCurveTo(x+w,y+h,x+w-r,y+h);ctx.lineTo(x+r,y+h);
    ctx.quadraticCurveTo(x,y+h,x,y+h-r);ctx.lineTo(x,y+r);
    ctx.quadraticCurveTo(x,y,x+r,y);ctx.closePath();
}
function lines(ctx,value,width){
    var text=String(value||'').replace(/[\r\n\t]+/g,' ').trim(),result=[],line='';
    var chars=Array.from(text);
    for(var i=0;i<chars.length;i++){
        var candidate=line+chars[i];
        if(ctx.measureText(candidate).width>width&&line){
            // Prefer a word boundary, but keep long unbroken text readable.
            var at=line.lastIndexOf(' ');
            if(at>0){result.push(line.slice(0,at));line=line.slice(at+1)+chars[i];}
            else{result.push(line);line=chars[i];}
            if(result.length===2){var tail=result[1];while(tail&&ctx.measureText(tail+'…').width>width)tail=tail.slice(0,-1);result[1]=tail+'…';return result;}
        }else line=candidate;
    }
    if(line||!result.length)result.push(line);
    return result;
}
function time(item){
    if(!item.timestamp)return '';
    var date=new Date(Number(item.timestamp));
    if(isNaN(date.getTime()))return '';
    var hour=date.getHours(),minute=('0'+date.getMinutes()).slice(-2);
    var clock=(hour%12||12)+':'+minute+(hour>=12?' PM':' AM');
    var now=new Date();
    if(date.toDateString()===now.toDateString())return clock;
    return ['Sun','Mon','Tue','Wed','Thu','Fri','Sat'][date.getDay()]+' '+(date.getMonth()+1)+'/'+date.getDate()+' · '+clock;
}
function status(item){
    return item.status==='sending'?'Sending':item.status==='unknown'?'Unconfirmed':
        item.status==='delivered'?'Delivered':item.status==='read'||item.status==='viewed'?'Read':'';
}
function paint(canvas,items,canCompose){
    var ctx=canvas.getContext('2d');ctx.clearRect(0,0,WIDTH,HEIGHT);
    ctx.fillStyle='#F5F7FB';rounded(ctx,0,0,WIDTH,408,18);ctx.fill();
    items.forEach(function(item,index){
        if(!item)return;
        var hasMedia=item.attachments&&item.attachments.length;
        var text=(!item.outgoing&&item.sender?item.sender+': ':'')+item.body+(hasMedia?' · Open':'');
        ctx.font='28px "Proxima Nova Soft", Arial, sans-serif';
        var wrapped=lines(ctx,text,MAX_BUBBLE-40);
        if(item.quote){wrapped=[lines(ctx,"↪ "+item.quote,MAX_BUBBLE-40)[0],wrapped[0]];}
        var measured=Math.max.apply(null,wrapped.map(function(line){return ctx.measureText(line).width;}));
        var w=Math.max(76,Math.min(MAX_BUBBLE,Math.ceil(measured)+40));
        var h=wrapped.length===1?43:62;
        var x=item.outgoing?WIDTH-w-18:18,y=index*ROW+4;
        ctx.fillStyle=item.outgoing?'#2465D9':'#E1E5EB';rounded(ctx,x,y,w,h,20);ctx.fill();
        var edge=item.outgoing?x+w:x;
        var direction=item.outgoing?1:-1;
        ctx.beginPath();ctx.moveTo(edge-direction*12,y+h-17);
        ctx.quadraticCurveTo(edge-direction*4,y+h-3,edge+direction*5,y+h+2);
        ctx.quadraticCurveTo(edge-direction*8,y+h+1,edge-direction*16,y+h-5);ctx.closePath();ctx.fill();
        ctx.fillStyle='#FFFFFF';ctx.textAlign='left';ctx.textBaseline='middle';
        wrapped.forEach(function(line,i){ctx.fillStyle=item.outgoing?(item.quote&&i===0?'#DAE7FF':'#FFFFFF'):(item.quote&&i===0?'#526276':'#172234');ctx.fillText(line,x+20,y+(wrapped.length===1?22:18+i*26));});
        var footer=[time(item),item.outgoing?status(item):'',item.edited?'Edited':'',item.reactions&&item.reactions.slice(0,4).join(' ')].filter(Boolean).join(' · ');
        if(footer){ctx.font='17px "Proxima Nova Soft", Arial, sans-serif';ctx.fillStyle='#536479';ctx.textAlign=item.outgoing?'right':'left';ctx.fillText(footer,item.outgoing?WIDTH-22:22,y+h+10);}
    });
    if(canCompose){ctx.strokeStyle='#596674';ctx.lineWidth=2;rounded(ctx,15,435,285,64,28);ctx.stroke();}
}
function draw(self,items,canCompose){
    if(!self.view||!self.view.stage||!global.PIXI||typeof document==='undefined')return false;
    if(!self.chatCanvas){
        self.chatCanvas=document.createElement('canvas');self.chatCanvas.width=WIDTH;self.chatCanvas.height=HEIGHT;
        self.chatTexture=global.PIXI.Texture.fromCanvas(self.chatCanvas);
        self.chatSprite=new global.PIXI.Sprite(self.chatTexture);
        self.chatSprite.position.set(420,185);self.view.stage.addChildAt(self.chatSprite,0);
    }
    paint(self.chatCanvas,items,canCompose);
    self.chatTexture.baseTexture.update();return true;
}
function clear(self){
    if(self.chatSprite){if(self.chatSprite.parent)self.chatSprite.parent.removeChild(self.chatSprite);self.chatSprite.destroy();self.chatTexture.destroy(true);}
    self.chatSprite=null;self.chatTexture=null;self.chatCanvas=null;
}
module.exports={draw:draw,clear:clear,paint:paint,lines:lines,time:time,status:status};
