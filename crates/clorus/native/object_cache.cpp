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
#include "llvm/Object/ObjectFile.h"
#include "llvm/Support/FileSystem.h"
#include "llvm/Support/MemoryBuffer.h"
#include "llvm/Support/Path.h"
#include "llvm/Support/raw_ostream.h"
#include "llvm/Support/xxhash.h"
#include "llvm-c/ExecutionEngine.h"
#include "llvm/IR/Module.h"

#include <cstdio>
#include <cstring>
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

  /// Key `M` by `Name`, the key an earlier `prepare` gave a module with the
  /// same IR (see `nameOf`). Returns whether its object is cached. A name
  /// made under another cache key (another LLVM, CPU or optimization
  /// level, as a cache directory shared between machines has) is not this
  /// cache's: `M` is keyed by its IR instead.
  bool prepareNamed(const Module *M, StringRef Name) {
    if (!Name.starts_with(saltPrefix()))
      return prepare(M);
    SmallString<256> Path(Dir);
    sys::path::append(Path, Name);
    bool Cached = sys::fs::exists(Path);
    Keys[M] = std::move(Path);
    return Cached;
  }

  /// The name of the key `M` is prepared with, empty if it is not.
  StringRef nameOf(const Module *M) const {
    auto Found = Keys.find(M);
    if (Found == Keys.end())
      return StringRef();
    return sys::path::filename(Found->second);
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
    auto Object = read(Path);
    if (Object)
      Keys.erase(Found);
    return Object;
  }

  /// The object `Name` names (see `nameOf`), with no module: null when it
  /// is not this cache's or not cached.
  std::unique_ptr<MemoryBuffer> objectNamed(StringRef Name) {
    if (!Name.starts_with(saltPrefix()))
      return nullptr;
    SmallString<256> Path(Dir);
    sys::path::append(Path, Name);
    return read(Path);
  }

private:
  /// The entry at `Path`, null if there is none.
  static std::unique_ptr<MemoryBuffer> read(const SmallString<256> &Path) {
    auto Buffer = MemoryBuffer::getFile(Path, /*IsText=*/false,
                                        /*RequiresNullTerminator=*/false);
    if (!Buffer)
      return nullptr;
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

  /// How this cache's entry names begin: its key's hash and a dash.
  std::string saltPrefix() const {
    uint64_t Salt = xxh3_64bits(ArrayRef<uint8_t>(
        reinterpret_cast<const uint8_t *>(Key.data()), Key.size()));
    char Prefix[32];
    std::snprintf(Prefix, sizeof Prefix, "%016llx-",
                  static_cast<unsigned long long>(Salt));
    return Prefix;
  }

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

// Key `Module` by `Name`, a key `clorus_object_cache_key` gave for a
// module with the same IR, without hashing it; whether its object is cached.
extern "C" bool clorus_object_cache_prepare_named(void *Cache, LLVMModuleRef Module,
                                                  const char *Name) {
  return static_cast<DiskObjectCache *>(Cache)->prepareNamed(unwrap(Module), Name);
}

// The key `Module` was prepared with, copied into `Out` (`Size` bytes,
// NUL-terminated); its length, 0 when it was not prepared or `Out` is too
// small.
extern "C" size_t clorus_object_cache_key(void *Cache, LLVMModuleRef Module, char *Out,
                                          size_t Size) {
  StringRef Name = static_cast<DiskObjectCache *>(Cache)->nameOf(unwrap(Module));
  if (Name.empty() || Name.size() >= Size)
    return 0;
  std::memcpy(Out, Name.data(), Name.size());
  Out[Name.size()] = '\0';
  return Name.size();
}

// The cached object `Name` names (a key `clorus_object_cache_key` gave),
// read: null when it is not this cache's, not cached, or not an object
// file. Free it with `clorus_object_free`.
extern "C" void *clorus_object_cache_read(void *Cache, const char *Name) {
  auto Buffer = static_cast<DiskObjectCache *>(Cache)->objectNamed(Name);
  if (!Buffer)
    return nullptr;
  auto Object = object::ObjectFile::createObjectFile(Buffer->getMemBufferRef());
  if (!Object) {
    consumeError(Object.takeError());
    return nullptr;
  }
  return new object::OwningBinary<object::ObjectFile>(std::move(*Object), std::move(Buffer));
}

// Add an object `clorus_object_cache_read` read to `Engine`, which takes
// it: its symbols resolve as a module's do.
extern "C" void clorus_engine_add_object(LLVMExecutionEngineRef Engine, void *Object) {
  auto *Binary = static_cast<object::OwningBinary<object::ObjectFile> *>(Object);
  unwrap(Engine)->addObjectFile(std::move(*Binary));
  delete Binary;
}

extern "C" void clorus_object_free(void *Object) {
  delete static_cast<object::OwningBinary<object::ObjectFile> *>(Object);
}

extern "C" void clorus_object_cache_free(void *Cache) {
  delete static_cast<DiskObjectCache *>(Cache);
}
