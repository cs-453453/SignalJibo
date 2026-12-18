import test from 'node:test';
import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import voice from '../signaljibo/lib/voice-notes.js';

function processFixture(){
    const child=new EventEmitter();child.stdout=new EventEmitter();child.stderr=new EventEmitter();child.kills=0;
    child.kill=()=>{child.kills++;queueMicrotask(()=>child.emit('close'));};
    return child;
}
test('voice note capture refuses privacy mode and discards a recording when privacy is enabled',async()=>{
    const jibo={privacyController:{enabled:true}};const child=processFixture();
    assert.throws(()=>voice.capture(jibo,{spawn:()=>child}),/privacy mode/i);
    jibo.privacyController.enabled=false;
    const job=voice.capture(jibo,{spawn:(command,args)=>{assert.equal(command,'/usr/bin/arecord');assert.deepEqual(args.slice(0,8),['-D','default','-f','S16_LE','-r','48000','-c','1']);return child;},initialize(){throw Error('must not encode private audio');}});
    const rejected=assert.rejects(job.promise,/Privacy mode enabled/);
    child.stdout.emit('data',Buffer.alloc(48000));jibo.privacyController.enabled=true;child.stdout.emit('data',Buffer.alloc(48000));
    await rejected;assert.equal(child.kills,1);
});
test('voice note cancellation stops the microphone and does not create an attachment',async()=>{
    const child=processFixture();const job=voice.capture({}, {spawn:()=>child,initialize(){throw Error('must not encode cancelled audio');}});
    const rejected=assert.rejects(job.promise,/Recording cancelled/);child.stdout.emit('data',Buffer.alloc(48000));job.cancel();await rejected;assert.equal(child.kills,1);
});
