/*
 * Copyright 2026 Stoolap Contributors
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 */

// Where MariaDB 11.8's server interfaces differ from 11.4's, the two
// series the plugin builds against. Include after the server headers.

#pragma once

#include "mysql_version.h"

#include <string>

// handlerton's transaction callbacks (commit, rollback, savepoints, ...)
// no longer take the handlerton itself in 11.8
#if MYSQL_VERSION_ID >= 110800
#define STOOLAP_HTON_ARG
#else
#define STOOLAP_HTON_ARG handlerton*,
#endif

namespace stoolap_compat {

// Whether two identifiers are one name to MariaDB (system_charset_info,
// case-insensitive)
inline bool same_name(const std::string& a, const std::string& b) {
#if MYSQL_VERSION_ID >= 110800
    return system_charset_info->strnncoll(a.data(), a.size(), b.data(),
                                          b.size()) == 0;
#else
    return my_strcasecmp(system_charset_info, a.c_str(), b.c_str()) == 0;
#endif
}

// `s` in lower case by files_charset_info, as MariaDB keeps a name it
// stores lowercased
inline void casedn(std::string& s) {
#if MYSQL_VERSION_ID >= 110800
    std::string out(s.size() * files_charset_info->casedn_multiply() + 1, '\0');
    out.resize(
        files_charset_info->casedn(s.data(), s.size(), out.data(), out.size()));
    s.swap(out);
#else
    s.resize(my_casedn_str(files_charset_info, s.data()));
#endif
}

}  // namespace stoolap_compat
