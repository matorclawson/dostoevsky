'use strict';
// Experimental SDK18. Pass the exact compiled addon bound to this thread's open compartment.
function experimentalPagedRanked(addon, on) {
  if (typeof on !== 'boolean') throw new TypeError('expected a boolean');
  return addon.vault18('experimentalPagedRanked', on, undefined, undefined, undefined);
}
module.exports = { experimentalPagedRanked };
