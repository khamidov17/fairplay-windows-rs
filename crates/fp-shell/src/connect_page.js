(function(){
  window.print=function(){};
  var refuse=function(){return Promise.reject(new DOMException('Not available here','SecurityError'));};
  window.showOpenFilePicker=refuse;
  window.showSaveFilePicker=refuse;
  window.showDirectoryPicker=refuse;
})();
