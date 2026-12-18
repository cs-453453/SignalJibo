// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var path=require('path'),assert=require('assert'),voice=require('../signaljibo/lib/voice-notes');
var input=Buffer.alloc(48000*2);
for(var i=0;i<48000;i++)input.writeInt16LE(Math.round(Math.sin(i*2*Math.PI*440/48000)*10000),i*2);
var result=voice.encode(input,require(path.resolve(process.argv[2])));
assert.strictEqual(result.type,'audio/mpeg');assert.strictEqual(result.duration,1);
assert(result.data.length>500&&result.data.length<input.length);
assert(result.data[0]===255&&(result.data[1]&224)===224,'MP3 sync header missing');
console.log('Signal Desktop MP3 voice encoder generated a one-second tone');
