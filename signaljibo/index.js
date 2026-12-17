// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var jibo = require('jibo');
var BeSkill = require('@be/be-framework').BeSkill;
var createScreen = require('./lib/screen');
var check = require('./lib/native-check');
var link = require('./lib/link');
var chat = require('./lib/chat');
var session = require('./lib/session');
var media = require('./lib/media');
module.exports = createScreen(jibo, BeSkill, function (mode, done) { return check(__dirname, mode, done); }, function (mode, event) { return link(__dirname, mode, event); }, function(demo,event){return demo ? chat(__dirname,true,event) : session.get(__dirname).attach(event);}, {
    incoming:function(){return session.test(__dirname).incoming();},
    attach:function(event){return session.test(__dirname).attach(event);},
    schedule:function(){session.test(__dirname).schedule();}
}, {available:function(){return media.available(__dirname);},start:function(setup,event){return media.start(__dirname,jibo,setup,event);},draw:media.draw});
