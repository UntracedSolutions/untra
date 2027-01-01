// Ожидания ворот capture берутся из этого файла: «//@ вид текст» — вызов на этой строке обязан быть в консоли с этим текстом (# — число).
console.log('c-log', 1, true); //@ log c-log 1 true
console.info('c-info'); //@ info c-info
console.debug('c-debug'); //@ debug c-debug
console.warn('c-warn'); //@ warning c-warn
console.error('c-error'); //@ error c-error
console.assert(1 > 2, 'c-assert'); //@ assert c-assert
console.trace('c-trace'); //@ trace c-trace
console.count('c-count'); //@ count c-count: 1
console.dir({ c: 'dir' }); //@ dir Object
console.table([{ c: 'table' }]); //@ table Array(1)
console.group('c-group'); //@ startGroup c-group
console.log('c-кириллица ✓'); //@ log c-кириллица ✓
console.groupEnd(); //@ endGroup console.groupEnd
console.groupCollapsed('c-collapsed'); //@ startGroupCollapsed c-collapsed
console.groupEnd(); //@ endGroup console.groupEnd
console.time('c-time');
console.timeLog('c-time'); //@ log c-time: # ms
console.timeEnd('c-time'); //@ timeEnd c-time: # ms

setTimeout(function () {
  throw new Error('c-uncaught'); //@ exception Uncaught Error: c-uncaught
}, 0);
Promise.reject(new Error('c-unhandled')); //@ unhandledrejection Uncaught (in promise) Error: c-unhandled
