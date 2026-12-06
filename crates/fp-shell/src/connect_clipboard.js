(function(){
  var stop=function(e){e.preventDefault();e.stopPropagation();if(e.stopImmediatePropagation)e.stopImmediatePropagation();};
  ['contextmenu','copy','cut','paste','dragstart','dragenter','dragover','drop'].forEach(function(n){window.addEventListener(n,stop,true);document.addEventListener(n,stop,true);});
  var input=function(e){var t=e.inputType||'';if(t==='insertFromPaste'||t==='insertFromDrop'||t==='insertFromPasteAsQuotation'||t==='deleteByCut'||t==='insertFromYank')stop(e);};
  window.addEventListener('beforeinput',input,true);
  document.addEventListener('beforeinput',input,true);
  var no=function(){return Promise.reject(new DOMException('Clipboard is turned off during the exam.','NotAllowedError'));};
  var methods=['read','readText','write','writeText'];
  try{var original=navigator.clipboard;if(original)methods.forEach(function(m){try{Object.defineProperty(original,m,{value:no,configurable:false,writable:false});}catch(_){}});}catch(_){}
  try{
    var fake={addEventListener:function(){},removeEventListener:function(){},dispatchEvent:function(){return false;}};
    methods.forEach(function(m){Object.defineProperty(fake,m,{value:no,configurable:false,writable:false});});
    Object.freeze(fake);
    Object.defineProperty(Navigator.prototype,'clipboard',{configurable:false,get:function(){return fake;}});
  }catch(_){}
  try{var ec=document.execCommand;document.execCommand=function(c){var k=String(c||'').toLowerCase();if(k==='copy'||k==='cut'||k==='paste'||k==='insertfrompaste')return false;return ec.apply(document,arguments);};}catch(_){}
})();
