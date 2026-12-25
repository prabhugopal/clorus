// Machine code the JIT generated, kept on disk between runs.
//
// MCJIT asks its ObjectCache for a module's object before generating code
// for it, and hands it the object it generated otherwise. Entries are keyed
// by a hash of the module's bitcode as the compiler emitted it, before any
// optimization, together with the key the cache was opened with (compiler,
// target, optimizations): a module whose IR is the same compiles to the
// same object, and any change to it is a different key, so an entry is
// never used for code it was not made from.
//
// A module is keyed by `clorus_object_cache_prepare` before it is
// optimized, which says whether its object is cached, so that optimizing
// is skipped for one that is; MCJIT's lookup then uses that key.

#include "llvm/ADT/DenseMap.h"
#include "llvm/Bitcode/BitcodeWriter.h"
#include "llvm/ExecutionEngine/ExecutionEngine.h"
#include "llvm/ExecutionEngine/ObjectCache.h"
#include "llvm/IR/Module.h"
#include "llvm/Support/FileSystem.h"
#include "llvm/Support/MemoryBuffer.h"
#include "llvm/Support/Path.h"
#include "llvm/Support/raw_ostream.h"
#include "llvm/Support/xxhash.h"
#include "llvm-c/ExecutionEngine.h"
#include "llvm/IR/Module.h"

#include <cstdio>
#include <string>

using namespace llvm;

namespace {

class DiskObjectCache final : public ObjectCache {
public:
  DiskObjectCache(std::string Dir, std::string Key)
      : Dir(std::move(Dir)), Key(std::move(Key)) {}

  /// Key `M` by its IR as it is now. Returns whether its object is cached.
  bool prepare(const Module *M) {
    SmallString<256> Path = entryPath(*M);
    bool Cached = sys::fs::exists(Path);
    Keys[M] = std::move(Path);
    return Cached;
  }

  void notifyObjectCompiled(const Module *M, MemoryBufferRef Obj) override {
    // Stored under the key it was looked up by: optimizing and generating
    // code change the module's IR, so hashing it now would give another.
    auto Found = Keys.find(M);
    if (Found == Keys.end())
      return;
    SmallString<256> Path = std::move(Found->second);
    Keys.erase(Found);
    if (sys::fs::create_directories(Dir))
      return;
    // Written whole, then renamed into place: a program starting meanwhile
    // reads all of an entry or none of it.
    SmallString<256> Temporary;
    int FD;
    if (sys::fs::createUniqueFile(Path + ".%%%%%%.tmp", FD, Temporary))
      return;
    {
      raw_fd_ostream Out(FD, /*shouldClose=*/true);
      Out.write(Obj.getBufferStart(), Obj.getBufferSize());
      if (Out.has_error()) {
        Out.clear_error();
        sys::fs::remove(Temporary);
        return;
      }
    }
    if (sys::fs::rename(Temporary, Path))
      sys::fs::remove(Temporary);
  }

  std::unique_ptr<MemoryBuffer> getObject(const Module *M) override {
    auto Found = Keys.find(M);
    if (Found == Keys.end())
      Found = Keys.try_emplace(M, entryPath(*M)).first;
    SmallString<256> Path = Found->second;
    auto Buffer = MemoryBuffer::getFile(Path, /*IsText=*/false,
                                        /*RequiresNullTerminator=*/false);
    if (!Buffer)
      return nullptr;
    Keys.erase(Found);
    // Its time is when it was last used, so trimming the cache keeps the
    // entries in use.
    if (auto FD = sys::fs::openNativeFileForWrite(Path, sys::fs::CD_OpenExisting, sys::fs::OF_None)) {
      sys::fs::setLastAccessAndModificationTime(*FD, sys::TimePoint<>(std::chrono::system_clock::now()));
      sys::fs::closeFile(*FD);
    }
    // MCJIT keeps the buffer it is given; copy it out of the mapping so
    // the entry can be replaced while this process runs.
    return MemoryBuffer::getMemBufferCopy((*Buffer)->getBuffer(),
                                          (*Buffer)->getBufferIdentifier());
  }

private:
  SmallString<256> entryPath(const Module &M) {
    SmallVector<char, 0> Bitcode;
    raw_svector_ostream Out(Bitcode);
    WriteBitcodeToFile(M, Out);
    uint64_t Hash = xxh3_64bits(ArrayRef<uint8_t>(
        reinterpret_cast<const uint8_t *>(Bitcode.data()), Bitcode.size()));
    uint64_t Salt = xxh3_64bits(ArrayRef<uint8_t>(
        reinterpret_cast<const uint8_t *>(Key.data()), Key.size()));
    char Name[64];
    std::snprintf(Name, sizeof Name, "%016llx-%016llx.o",
                  static_cast<unsigned long long>(Salt),
                  static_cast<unsigned long long>(Hash));
    SmallString<256> Path(Dir);
    sys::path::append(Path, Name);
    return Path;
  }

  std::string Dir;
  std::string Key;
  /// Modules keyed and not yet loaded, by their key, until their object
  /// is found or the one generated for them is stored.
  DenseMap<const Module *, SmallString<256>> Keys;
};

} // namespace

// Give `Engine` (an MCJIT engine) a cache of the objects it generates in
// `Dir`, its entries keyed by `Key` as well as by each module's code. The
// engine owns nothing: the cache lives until `clorus_object_cache_free`,
// which must not come before the engine is disposed of.
extern "C" void *clorus_object_cache_attach(LLVMExecutionEngineRef Engine,
                                            const char *Dir, const char *Key) {
  auto *Cache = new DiskObjectCache(Dir, Key);
  unwrap(Engine)->setObjectCache(Cache);
  return Cache;
}

// Key `Module` by its IR as it is now, before it is optimized; whether
// its object is cached, so optimizing it can be skipped.
extern "C" bool clorus_object_cache_prepare(void *Cache, LLVMModuleRef Module) {
  return static_cast<DiskObjectCache *>(Cache)->prepare(unwrap(Module));
}

extern "C" void clorus_object_cache_free(void *Cache) {
  delete static_cast<DiskObjectCache *>(Cache);
}
