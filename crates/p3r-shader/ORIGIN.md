# Where this crate comes from

A Rust port of the shader translator of Ryujinx 1.3.2 (`Ryujinx.Graphics.Shader`, parts of `Ryujinx.Common`) and of `Spv.Generator`, with the local changes the C# copy had. Both are MIT; their notices are in `licenses/` and go with every copy.

The C# copy also had a mesh shader file under GPL-3.0-or-later (`InstEmitAmpereMesh.cs`). It was not ported: the game has no mesh shaders. The C# sources are in this repository's history before the commit that added this file.
