# Scene assembly

Enable the `scene` feature to inspect models, walkmeshes, blueprints and areas
without starting a renderer. The loader resolves textures, materials and
dependencies through the resource manager and records where each came from.

Area objects load on demand. Inspection keeps the instance and blueprint GFF data
separate so you can tell which values came from the blueprint. Scene data also
includes animations, attachments, collisions and the environment.
