// SPDX-License-Identifier: AGPL-3.0-only
'use strict';
var jibo = require('jibo');
var BeSkill = require('@be/be-framework').BeSkill;
var createScreen = require('./lib/screen');
var check = require('./lib/native-check');
module.exports = createScreen(jibo, BeSkill, function (mode, done) { return check(__dirname, mode, done); });
