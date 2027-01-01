[...document.querySelectorAll('html,body,[id]')].map(e => {
  let r = e.getBoundingClientRect();
  return (e.id || e.localName) + ' client ' + [e.clientLeft, e.clientTop, e.clientWidth, e.clientHeight]
    + ' offset ' + [e.offsetWidth, e.offsetHeight] + ' rect ' + [r.x, r.y, r.width, r.height];
}).join('; ')
